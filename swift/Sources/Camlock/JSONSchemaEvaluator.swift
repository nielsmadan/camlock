struct SchemaAnnotations {
    var properties: Set<ExactString> = []
    var allItems = false
    var prefixItems = 0
    var items: Set<Int> = []

    mutating func merge(_ other: SchemaAnnotations) {
        properties.formUnion(other.properties)
        allItems = allItems || other.allItems
        prefixItems = max(prefixItems, other.prefixItems)
        items.formUnion(other.items)
    }

    func evaluatedItem(_ index: Int) -> Bool {
        allItems || index < prefixItems || items.contains(index)
    }
}

struct SchemaContext {
    let base: String
    let scope: DynamicScope?

    func entering(_ schema: JSONValue) -> SchemaContext {
        SchemaContext(base: subresourceBase(of: schema, base: base), scope: scope)
    }
}

struct KeywordFrame {
    let instance: JSONValue
    let schema: JSONObject
    let context: SchemaContext
    let collect: Bool
}

typealias KeywordRule = @Sendable (SchemaEvaluator, KeywordFrame, JSONValue, inout SchemaAnnotations) throws -> Bool

final class RegexCache {
    private(set) var compiled: [ExactString: ECMARegex]

    init(_ compiled: [ExactString: ECMARegex] = [:]) {
        self.compiled = compiled
    }

    func regex(_ pattern: String) throws -> ECMARegex {
        let key = ExactString(pattern)
        if let regex = compiled[key] {
            return regex
        }
        guard let regex = try? ECMARegex(pattern) else {
            throw CamlockError(.invalidSchema)
        }
        compiled[key] = regex
        return regex
    }

    func compiles(_ pattern: String) -> Bool {
        (try? regex(pattern)) != nil
    }
}

final class SchemaEvaluator {
    private static let budgetInterval = 64

    let registry: SchemaRegistry
    let budget: ValidationBudget
    let regexes: RegexCache
    let assertsRegexFormat: Bool
    private let maxDepth: Int
    private var depth = 0
    private var evaluations = 0

    init(
        registry: SchemaRegistry, budget: ValidationBudget, regexes: RegexCache, maxDepth: Int,
        assertsRegexFormat: Bool = false,
    ) {
        self.registry = registry
        self.budget = budget
        self.regexes = regexes
        self.maxDepth = maxDepth
        self.assertsRegexFormat = assertsRegexFormat
    }

    func isValid(_ instance: JSONValue, against schema: JSONValue, base: String) throws -> Bool {
        try budget.check()
        return try evaluate(instance, schema, SchemaContext(base: base, scope: nil), collect: false) != nil
    }

    func evaluate(
        _ instance: JSONValue, _ schema: JSONValue, _ context: SchemaContext, collect: Bool,
    ) throws -> SchemaAnnotations? {
        switch schema {
        case let .bool(allowed):
            return allowed ? SchemaAnnotations() : nil
        case let .object(object):
            depth += 1
            defer { depth -= 1 }
            guard depth <= maxDepth else {
                throw CamlockError(.invalidSchema)
            }
            evaluations += 1
            if evaluations.isMultiple(of: Self.budgetInterval) {
                try budget.check()
            }
            return try evaluateObject(instance, object, context, collect: collect)
        default:
            throw CamlockError(.invalidSchema)
        }
    }

    func descend(
        _ instance: JSONValue, _ schema: JSONValue, _ frame: KeywordFrame, collect: Bool = false,
    ) throws -> SchemaAnnotations? {
        try evaluate(instance, schema, frame.context.entering(schema), collect: collect)
    }

    func follow(_ reference: JSONValue, _ frame: KeywordFrame, _ annotations: inout SchemaAnnotations) throws -> Bool {
        guard let reference = reference.stringValue else {
            throw CamlockError(.invalidSchema)
        }
        let resolved = try registry.lookup(reference, base: frame.context.base, scope: frame.context.scope)
        let context = SchemaContext(base: resolved.base, scope: resolved.scope)
        guard let result = try evaluate(frame.instance, resolved.contents, context, collect: frame.collect) else {
            return false
        }
        annotations.merge(result)
        return true
    }

    private func evaluateObject(
        _ instance: JSONValue, _ schema: JSONObject, _ context: SchemaContext, collect: Bool,
    ) throws -> SchemaAnnotations? {
        let unevaluatedItems = schema["unevaluatedItems"]
        let unevaluatedProperties = schema["unevaluatedProperties"]
        let needsAnnotations = collect || unevaluatedItems != nil || unevaluatedProperties != nil
        let frame = KeywordFrame(instance: instance, schema: schema, context: context, collect: needsAnnotations)
        var annotations = SchemaAnnotations()
        for entry in schema.entries {
            guard let rule = schemaKeywordRules[ExactString(entry.key)] else {
                continue
            }
            guard try rule(self, frame, entry.value, &annotations) else {
                return nil
            }
        }
        if let unevaluatedItems {
            guard try applyUnevaluatedItems(frame, unevaluatedItems, &annotations) else {
                return nil
            }
        }
        if let unevaluatedProperties {
            guard try applyUnevaluatedProperties(frame, unevaluatedProperties, &annotations) else {
                return nil
            }
        }
        return annotations
    }
}

let schemaKeywordRules: [ExactString: KeywordRule] = {
    let rules: [(String, KeywordRule)] = [
        ("$ref", { try $0.follow($2, $1, &$3) }),
        ("$dynamicRef", { try $0.follow($2, $1, &$3) }),
        ("type", { evaluator, frame, value, _ in try evaluator.applyType(frame, value) }),
        ("enum", { evaluator, frame, value, _ in try evaluator.applyEnum(frame, value) }),
        ("const", { _, frame, value, _ in schemaValuesEqual(frame.instance, value) }),
        (
            "multipleOf",
            { evaluator, frame, value, _ in try evaluator.applyNumber(frame, value) { $0.isMultiple(of: $1) } },
        ),
        ("minimum", { evaluator, frame, value, _ in try evaluator.applyNumber(frame, value) { $0 >= $1 } }),
        ("maximum", { evaluator, frame, value, _ in try evaluator.applyNumber(frame, value) { $0 <= $1 } }),
        ("exclusiveMinimum", { evaluator, frame, value, _ in try evaluator.applyNumber(frame, value) { $0 > $1 } }),
        ("exclusiveMaximum", { evaluator, frame, value, _ in try evaluator.applyNumber(frame, value) { $0 < $1 } }),
        ("minLength", { evaluator, frame, value, _ in try evaluator.applyLength(frame, value) { $0 >= $1 } }),
        ("maxLength", { evaluator, frame, value, _ in try evaluator.applyLength(frame, value) { $0 <= $1 } }),
        ("pattern", { evaluator, frame, value, _ in try evaluator.applyPattern(frame, value) }),
        ("format", { evaluator, frame, value, _ in evaluator.applyFormat(frame, value) }),
        ("minItems", { evaluator, frame, value, _ in try evaluator.applyItemCount(frame, value) { $0 >= $1 } }),
        ("maxItems", { evaluator, frame, value, _ in try evaluator.applyItemCount(frame, value) { $0 <= $1 } }),
        ("uniqueItems", { evaluator, frame, value, _ in try evaluator.applyUniqueItems(frame, value) }),
        ("prefixItems", { try $0.applyPrefixItems($1, $2, &$3) }),
        ("items", { try $0.applyItems($1, $2, &$3) }),
        ("contains", { try $0.applyContains($1, $2, &$3) }),
        ("properties", { try $0.applyProperties($1, $2, &$3) }),
        ("patternProperties", { try $0.applyPatternProperties($1, $2, &$3) }),
        ("additionalProperties", { try $0.applyAdditionalProperties($1, $2, &$3) }),
        ("propertyNames", { evaluator, frame, value, _ in try evaluator.applyPropertyNames(frame, value) }),
        ("required", { evaluator, frame, value, _ in try evaluator.applyRequired(frame, value) }),
        (
            "minProperties",
            { evaluator, frame, value, _ in try evaluator.applyPropertyCount(frame, value) { $0 >= $1 } },
        ),
        (
            "maxProperties",
            { evaluator, frame, value, _ in try evaluator.applyPropertyCount(frame, value) { $0 <= $1 } },
        ),
        ("dependentRequired", { evaluator, frame, value, _ in try evaluator.applyDependentRequired(frame, value) }),
        ("dependentSchemas", { try $0.applyDependentSchemas($1, $2, &$3) }),
        ("allOf", { try $0.applyAllOf($1, $2, &$3) }),
        ("anyOf", { try $0.applyAnyOf($1, $2, &$3) }),
        ("oneOf", { try $0.applyOneOf($1, $2, &$3) }),
        ("not", { evaluator, frame, value, _ in try evaluator.descend(frame.instance, value, frame) == nil }),
        ("if", { try $0.applyIf($1, $2, &$3) }),
    ]
    return Dictionary(uniqueKeysWithValues: rules.map { (ExactString($0.0), $0.1) })
}()
