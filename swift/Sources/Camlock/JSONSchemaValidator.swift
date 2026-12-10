import Foundation

struct ValidationLimits: Sendable {
    static let standard = ValidationLimits()
    static let stackSize = 8 << 20
    static let maximumPageTimeout = 1e9

    var regexTimeout: Duration
    var maxDepth: Int
    var clock: ValidationClock

    init(
        regexTimeout: Duration = .seconds(3),
        maxDepth: Int = 256,
        clock: @escaping ValidationClock = { SuspendingClock().now },
    ) {
        self.regexTimeout = regexTimeout
        self.maxDepth = maxDepth
        self.clock = clock
    }

    func budget(until deadline: SuspendingClock.Instant?, cancellation: ValidationCancellation) -> ValidationBudget {
        let deadline = deadline ?? clock() + .seconds(Self.maximumPageTimeout)
        return ValidationBudget(deadline: deadline, cancellation: cancellation, now: clock)
    }
}

struct PreparedSchema: Sendable {
    let wire: JSONObject
    let usesRegex: Bool
    let base: String
    let registry: SchemaRegistry
    let regexes: [ExactString: ECMARegex]

    func evaluate(_ instance: JSONObject, budget: ValidationBudget, limits: ValidationLimits) throws -> Bool {
        let evaluator = SchemaEvaluator(
            registry: registry, budget: budget, regexes: RegexCache(regexes), maxDepth: limits.maxDepth,
        )
        return try evaluator.isValid(.object(instance), against: .object(wire), base: base)
    }
}

func prepareSchema(_ schema: JSONObject, limits: ValidationLimits = .standard) async throws -> PreparedSchema {
    guard schema["type"]?.stringValue.map({ exactEqual($0, "object") }) == true,
          !hasDuplicateKeys(.object(schema)), hasExactNumbers(.object(schema))
    else {
        throw CamlockError(.invalidSchema)
    }
    return try await runValidationWork { cancellation in
        var preparation = SchemaPreparation(
            schema, budget: limits.budget(until: nil, cancellation: cancellation), limits: limits,
        )
        do {
            return try preparation.run()
        } catch is CamlockError {
            throw CamlockError(.invalidSchema)
        }
    }
}

func validateStructuredOutput(
    text: String, schema: PreparedSchema, statusCode: Int?, limits: ValidationLimits = .standard,
) async throws -> JSONObject {
    let parsed = try parseStructuredOutput(text, statusCode: statusCode)
    let deadline = schema.usesRegex ? limits.clock() + limits.regexTimeout : nil
    try await evaluateStructuredOutput(
        parsed,
        schema: schema,
        statusCode: statusCode,
        limits: limits,
        deadline: deadline,
    )
    return parsed
}

private func parseStructuredOutput(_ text: String, statusCode: Int?) throws -> JSONObject {
    guard let parsed = JSONCodec.readObject(text: text), hasExactNumbers(.object(parsed)) else {
        throw CamlockError(.invalidStructuredOutput, statusCode: statusCode)
    }
    return parsed
}

private func evaluateStructuredOutput(
    _ parsed: JSONObject, schema: PreparedSchema, statusCode: Int?, limits: ValidationLimits,
    deadline: SuspendingClock.Instant?,
) async throws {
    let valid = try await runValidationWork { cancellation in
        do {
            return try schema.evaluate(
                parsed, budget: limits.budget(until: deadline, cancellation: cancellation), limits: limits,
            )
        } catch let error as CamlockError {
            throw CamlockError(error.code, statusCode: statusCode)
        }
    }
    guard valid else {
        throw CamlockError(.invalidStructuredOutput, statusCode: statusCode)
    }
}

final class BatchSchemaValidator {
    private let schema: PreparedSchema
    private let limits: ValidationLimits
    private let deadline: SuspendingClock.Instant
    private var budgetHit = false

    init(schema: PreparedSchema, pageTimeout: TimeInterval, limits: ValidationLimits = .standard) {
        self.schema = schema
        self.limits = limits
        let seconds = pageTimeout.isNaN ? 0 : max(0, min(pageTimeout, ValidationLimits.maximumPageTimeout))
        deadline = limits.clock() + .seconds(seconds)
    }

    var budgetExhausted: Bool {
        budgetHit || limits.clock() >= deadline
    }

    func checkBudget(statusCode: Int) throws {
        if budgetExhausted {
            throw CamlockError(.timeout, statusCode: statusCode)
        }
    }

    func validate(text: String, statusCode: Int) async throws -> JSONObject {
        guard schema.usesRegex else {
            return try await validateStructuredOutput(
                text: text,
                schema: schema,
                statusCode: statusCode,
                limits: limits,
            )
        }
        let now = limits.clock()
        let remaining = deadline - now
        guard remaining > .zero else {
            throw CamlockError(.timeout, statusCode: statusCode)
        }
        let parsed = try parseStructuredOutput(text, statusCode: statusCode)
        let clipped = remaining < limits.regexTimeout
        do {
            try await evaluateStructuredOutput(
                parsed, schema: schema, statusCode: statusCode, limits: limits,
                deadline: clipped ? deadline : now + limits.regexTimeout,
            )
        } catch let error as CamlockError where error.code == .timeout {
            budgetHit = budgetHit || clipped
            throw error
        }
        return parsed
    }
}

func runValidationWork<Value: Sendable>(
    _ work: @escaping @Sendable (ValidationCancellation) throws -> Value,
) async throws -> Value {
    let cancellation = ValidationCancellation()
    return try await withTaskCancellationHandler {
        try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Value, any Error>) in
            let thread = Thread {
                continuation.resume(with: Result { try work(cancellation) })
            }
            thread.name = "camlock.schema-validation"
            thread.stackSize = ValidationLimits.stackSize
            thread.start()
        }
    } onCancel: {
        cancellation.cancel()
    }
}

private struct SchemaPreparation {
    private struct Pending {
        let contents: JSONValue
        let base: String
        let scope: DynamicScope?
        let checksSchema: Bool
    }

    private struct VisitKey: Hashable {
        let base: ExactString
        let contents: JSONValue
    }

    private let schema: JSONObject
    private let base: String
    private let registry: SchemaRegistry
    private let budget: ValidationBudget
    private let metaValidator: SchemaEvaluator
    private var usesRegex: Bool

    init(_ schema: JSONObject, budget: ValidationBudget, limits: ValidationLimits) {
        self.schema = schema
        self.budget = budget
        base = schemaID(of: .object(schema)) ?? ""
        var registry = SchemaRegistry.metaSchemas
        registry.register(.object(schema), uri: base)
        self.registry = registry
        metaValidator = SchemaEvaluator(
            registry: .metaSchemas, budget: budget, regexes: RegexCache(), maxDepth: limits.maxDepth * 4,
            assertsRegexFormat: true,
        )
        usesRegex = mentionsRegex(.object(schema))
    }

    mutating func run() throws -> PreparedSchema {
        var pending = [Pending(contents: .object(schema), base: base, scope: nil, checksSchema: true)]
        var visited: Set<VisitKey> = []
        while let item = pending.popLast() {
            try budget.check()
            guard let object = item.contents.objectValue,
                  visited.insert(VisitKey(base: ExactString(item.base), contents: item.contents)).inserted
            else {
                continue
            }
            try check(object, item)
            for keyword in ["$ref", "$dynamicRef"] {
                guard let reference = object[keyword] else {
                    continue
                }
                guard let reference = reference.stringValue else {
                    throw CamlockError(.invalidSchema)
                }
                let resolved = try registry.lookup(reference, base: item.base, scope: item.scope)
                guard resolved.contents.objectValue != nil || resolved.contents.boolValue != nil else {
                    throw CamlockError(.invalidSchema)
                }
                pending.append(
                    Pending(
                        contents: resolved.contents,
                        base: resolved.base,
                        scope: resolved.scope,
                        checksSchema: true,
                    ),
                )
            }
            pending.append(contentsOf: SchemaKeywords.subresources(of: object).map { child in
                Pending(
                    contents: child, base: subresourceBase(of: child, base: item.base), scope: item.scope,
                    checksSchema: false,
                )
            })
        }
        return PreparedSchema(
            wire: schema, usesRegex: usesRegex, base: base, registry: registry,
            regexes: metaValidator.regexes.compiled,
        )
    }

    private mutating func check(_ object: JSONObject, _ item: Pending) throws {
        if let dialect = object["$schema"] {
            guard let dialect = dialect.stringValue,
                  exactEqual(dialect, draft202012SchemaURI) || exactEqual(dialect, draft202012SchemaURI + "#")
            else {
                throw CamlockError(.invalidSchema)
            }
        }
        guard item.checksSchema else {
            return
        }
        guard try metaValidator.isValid(item.contents, against: SchemaRegistry.metaSchema, base: draft202012SchemaURI)
        else {
            throw CamlockError(.invalidSchema)
        }
        usesRegex = usesRegex || mentionsRegex(item.contents)
    }
}
