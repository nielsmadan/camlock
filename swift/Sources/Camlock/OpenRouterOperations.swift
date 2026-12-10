import Foundation

extension OpenRouter {
    static func messagePayload(_ messages: [Message]) -> JSONValue {
        .array(messages.map { .object(orderedObject([
            ("role", .string($0.role.rawValue)),
            ("content", .string($0.content)),
        ])) })
    }

    static func completionBody(
        model: String, messages: [Message], schema: PreparedSchema?, reasoningEffort: ReasoningEffort?,
        maxTokens: Int?,
    ) -> [(String, JSONValue)] {
        var body: [(String, JSONValue)] = [
            ("model", .string(model)), ("messages", messagePayload(messages)), ("stream", false),
        ]
        if let reasoningEffort {
            body.append(("reasoning", .object(orderedObject([("effort", .string(reasoningEffort.rawValue))]))))
        }
        if let maxTokens {
            body.append(("max_tokens", .number(JSONNumber(integer: maxTokens))))
        }
        if let schema {
            let format = orderedObject([
                ("name", "camlock_response"), ("strict", true), ("schema", .object(schema.wire)),
            ])
            body.append(("response_format", .object(orderedObject([
                ("type", "json_schema"), ("json_schema", .object(format)),
            ]))))
        }
        return body
    }

    static func completionFields(_ result: JSONObject, status: Int) throws -> (model: String, text: String) {
        guard let choices = result["choices"]?.arrayValue, let first = choices.first?.objectValue,
              choices.allSatisfy({ $0.objectValue != nil })
        else {
            throw CamlockError(.invalidResponse, statusCode: status)
        }
        for case let .object(choice) in choices where isPresent(choice["error"]) {
            throw providerError(status: status, details: choice["error"])
        }
        try checkFinish(first, status: status)
        let model = try responseModel(result, status: status)
        guard case let .object(message)? = first["message"] else {
            throw CamlockError(.invalidResponse, statusCode: status)
        }
        let content = message["content"]
        if isPresent(content), content?.stringValue == nil {
            throw CamlockError(.invalidResponse, statusCode: status)
        }
        guard let text = content?.stringValue, !isBlank(text), !isTruthy(message["tool_calls"]),
              !isTruthy(message["function_call"])
        else {
            throw CamlockError(.incompleteResponse, statusCode: status)
        }
        return (model, text)
    }

    private static func checkFinish(_ choice: JSONObject, status: Int) throws {
        let finish = choice["finish_reason"]
        if isExactString(finish, "error") {
            throw CamlockError(.providerError, statusCode: status)
        }
        if isExactString(finish, "content_filter") || isTruthy(choice["message"]?.objectValue?["refusal"]) {
            throw CamlockError(.contentFiltered, statusCode: status)
        }
        if isPresent(finish), finish?.stringValue == nil {
            throw CamlockError(.invalidResponse, statusCode: status)
        }
        guard isExactString(finish, "stop") else {
            throw CamlockError(.incompleteResponse, statusCode: status)
        }
    }

    func complete(
        _ call: OpenRouterCall, messages: [Message], schema: PreparedSchema?, reasoningEffort: ReasoningEffort?,
        maxTokens: Int?,
    ) async throws -> Completion {
        var payload = Self.completionBody(
            model: call.model, messages: messages, schema: schema, reasoningEffort: reasoningEffort,
            maxTokens: maxTokens,
        )
        if let routing = Self.routing(call.privacy, requireParameters: schema != nil) {
            payload.append(("provider", .object(routing)))
        }
        let result = try await request(
            apiKey: call.apiKey, method: .post, path: "v1/chat/completions", timeout: call.timeout,
            payload: orderedObject(payload),
        )
        let (actualModel, text) = try Self.completionFields(result.object, status: result.status)
        var parsed: JSONObject?
        if let schema {
            parsed = try await validateStructuredOutput(
                text: text, schema: schema, statusCode: result.status, limits: limits,
            )
        }
        return Completion(
            provider: .openrouter, model: actualModel, text: text, parsed: parsed,
            usage: Self.completionUsage(result.object),
        )
    }

    func decide(
        _ call: OpenRouterCall, state: String, questions: [(name: String, instructions: String)],
    ) async throws -> Decision {
        let questionPayload = orderedObject(questions.map { question in
            (question.name, .object(orderedObject([
                ("type", "noul"), ("instructions", .string(question.instructions)),
            ])))
        })
        let result = try await decisionRequest(call, state: state, questions: questionPayload)
        let actualModel = try Self.responseModel(result.object, status: result.status)
        let answers = try decisionAnswers(
            result.object["answers"], names: questions.map(\.name), status: result.status,
        )
        return Decision(
            provider: .openrouter, model: actualModel, answers: answers,
            usage: Self.usage(result.object, promptField: "input_tokens", completionField: "output_tokens"),
        )
    }

    func choose(
        _ call: OpenRouterCall, state: String, instructions: String, options: [ChoiceOption],
    ) async throws -> Choice {
        let criteria = orderedObject(options.map { ($0.name, .string($0.description)) })
        let question = orderedObject([
            ("type", "choice"), ("instructions", .string(instructions)), ("criteria", .object(criteria)),
        ])
        let result = try await decisionRequest(
            call, state: state, questions: orderedObject([("choice", .object(question))]),
        )
        let actualModel = try Self.responseModel(result.object, status: result.status)
        let (winner, probabilities) = try choiceAnswer(
            result.object["answers"], options: options.map(\.name), status: result.status,
        )
        return Choice(
            provider: .openrouter, model: actualModel, winner: winner, probabilities: probabilities,
            usage: Self.usage(result.object, promptField: "input_tokens", completionField: "output_tokens"),
        )
    }

    private func decisionRequest(
        _ call: OpenRouterCall, state: String, questions: JSONObject,
    ) async throws -> OpenRouterResult {
        var payload: [(String, JSONValue)] = [
            ("model", .string(call.model)), ("state", .string(state)), ("questions", .object(questions)),
        ]
        if let routing = Self.routing(call.privacy) {
            payload.append(("provider", .object(routing)))
        }
        return try await request(
            apiKey: call.apiKey, method: .post, path: "alpha/decisions", timeout: call.timeout,
            payload: orderedObject(payload),
        )
    }

    func embed(
        _ call: OpenRouterCall, texts: [String], dimensions: Int?, inputType: String?,
    ) async throws -> Embeddings {
        var payload: [(String, JSONValue)] = [
            ("model", .string(call.model)), ("input", .array(texts.map(JSONValue.string))),
            ("encoding_format", "base64"),
        ]
        if let dimensions {
            payload.append(("dimensions", .number(JSONNumber(integer: dimensions))))
        }
        if let inputType {
            payload.append(("input_type", .string(inputType)))
        }
        if let routing = Self.routing(call.privacy) {
            payload.append(("provider", .object(routing)))
        }
        let result = try await request(
            apiKey: call.apiKey, method: .post, path: "v1/embeddings", timeout: call.timeout,
            payload: orderedObject(payload),
        )
        let actualModel = try Self.responseModel(result.object, status: result.status)
        let vectors = try embeddingVectors(
            result.object["data"], count: texts.count, dimensions: dimensions, status: result.status,
        )
        return Embeddings(
            provider: .openrouter, model: actualModel, vectors: vectors, dimensions: vectors[0].count,
            usage: Self.usage(result.object, promptField: "prompt_tokens", completionField: nil),
        )
    }

    func rerank(
        _ call: OpenRouterCall, query: String, documents: [String], topN: Int?,
    ) async throws -> Ranking {
        let limit = topN.map { min($0, documents.count) } ?? documents.count
        var payload: [(String, JSONValue)] = [
            ("model", .string(call.model)), ("query", .string(query)),
            ("documents", .array(documents.map(JSONValue.string))),
        ]
        if topN != nil {
            payload.append(("top_n", .number(JSONNumber(integer: limit))))
        }
        if let routing = Self.routing(call.privacy) {
            payload.append(("provider", .object(routing)))
        }
        let result = try await request(
            apiKey: call.apiKey, method: .post, path: "v1/rerank", timeout: call.timeout,
            payload: orderedObject(payload),
        )
        let actualModel = try Self.responseModel(result.object, status: result.status)
        let ranked = try rankedDocuments(
            result.object["results"], count: documents.count, limit: limit, status: result.status,
        )
        return Ranking(
            provider: .openrouter, model: actualModel, results: ranked,
            usage: Self.usage(result.object, promptField: "total_tokens", completionField: nil),
        )
    }
}

private func probability(_ value: JSONValue?) -> Double? {
    nonnegativeFloat(value).flatMap { $0 <= 1 ? $0 : nil }
}

private func hasExactKeys(_ object: JSONObject, _ names: [String]) -> Bool {
    object.count == names.count && names.allSatisfy(object.containsExactKey)
}

private func decisionAnswers(_ value: JSONValue?, names: [String], status: Int) throws -> [String: Double] {
    guard case let .object(answers)? = value, hasExactKeys(answers, names) else {
        throw CamlockError(.invalidResponse, statusCode: status)
    }
    var probabilities: [String: Double] = [:]
    for entry in answers {
        guard case let .object(answer) = entry.value else {
            throw CamlockError(.invalidResponse, statusCode: status)
        }
        if isExactString(answer["type"], "refusal") {
            throw CamlockError(.contentFiltered, statusCode: status)
        }
        guard isExactString(answer["type"], "noul"), let value = probability(answer["noul"]) else {
            throw CamlockError(.invalidResponse, statusCode: status)
        }
        probabilities[entry.key] = value
    }
    return probabilities
}

private func choiceAnswer(
    _ value: JSONValue?, options: [String], status: Int,
) throws -> (String, [OptionProbability]) {
    guard case let .object(answers)? = value, hasExactKeys(answers, ["choice"]),
          case let .object(answer)? = answers["choice"]
    else {
        throw CamlockError(.invalidResponse, statusCode: status)
    }
    if isExactString(answer["type"], "refusal") {
        throw CamlockError(.contentFiltered, statusCode: status)
    }
    guard isExactString(answer["type"], "choice"), let winner = answer["choice"]?.stringValue,
          options.contains(where: { exactEqual($0, winner) }),
          case let .object(raw)? = answer["probabilities"], hasExactKeys(raw, options)
    else {
        throw CamlockError(.invalidResponse, statusCode: status)
    }
    let probabilities = try options.map { option in
        guard let value = probability(raw[option]) else {
            throw CamlockError(.invalidResponse, statusCode: status)
        }
        return OptionProbability(option: option, probability: value)
    }
    return (winner, probabilities)
}

private func embeddingVectors(_ value: JSONValue?, count: Int, dimensions: Int?, status: Int) throws -> [[Double]] {
    let invalid = CamlockError(.invalidResponse, statusCode: status)
    guard let data = value?.arrayValue, data.count == count else {
        throw invalid
    }
    let items = try data.map { item in
        guard let object = item.objectValue else {
            throw invalid
        }
        return object
    }
    let indexed = items.filter { $0.containsExactKey("index") }
    var ordered = items
    if !indexed.isEmpty {
        let indices = indexed.map { integerValue($0["index"]) }
        guard indexed.count == count, indices.allSatisfy({ $0 != nil }),
              indices.compactMap(\.self).sorted() == Array(0 ..< count)
        else {
            throw invalid
        }
        ordered = zip(indices.compactMap(\.self), items).sorted { $0.0 < $1.0 }.map(\.1)
    }
    let vectors = try ordered.map { try vector($0["embedding"], status: status) }
    let length = vectors[0].count
    guard vectors.allSatisfy({ $0.count == length }), dimensions.map({ $0 == length }) ?? true else {
        throw invalid
    }
    return vectors
}

private func vector(_ value: JSONValue?, status: Int) throws -> [Double] {
    var numbers: [Double?]
    switch value {
    case let .string(text)?:
        guard let raw = decodeBase64(text), !raw.isEmpty, raw.count.isMultiple(of: 4) else {
            throw CamlockError(.invalidResponse, statusCode: status)
        }
        numbers = littleEndianFloats(raw)
    case let .array(items)?:
        numbers = items.map(finiteFloat)
    default:
        numbers = []
    }
    let values = numbers.compactMap(\.self)
    guard !values.isEmpty, values.count == numbers.count else {
        throw CamlockError(.invalidResponse, statusCode: status)
    }
    return values
}

private func littleEndianFloats(_ raw: [UInt8]) -> [Double?] {
    raw.withUnsafeBytes { buffer in
        stride(from: 0, to: buffer.count, by: 4).map { offset in
            let bits = UInt32(littleEndian: buffer.loadUnaligned(fromByteOffset: offset, as: UInt32.self))
            let number = Double(Float(bitPattern: bits))
            return number.isFinite ? number : nil
        }
    }
}

func decodeBase64(_ text: String) -> [UInt8]? {
    let bytes = Array(text.utf8)
    guard bytes.count.isMultiple(of: 4) else {
        return nil
    }
    let padding = bytes.reversed().prefix { $0 == UInt8(ascii: "=") }.count
    guard padding <= 2, !(bytes.count == padding && padding > 0) else {
        return nil
    }
    var sextets: [UInt8] = []
    sextets.reserveCapacity(bytes.count - padding)
    for byte in bytes.dropLast(padding) {
        guard let sextet = base64Value(byte) else {
            return nil
        }
        sextets.append(sextet)
    }
    var output: [UInt8] = []
    output.reserveCapacity(sextets.count * 3 / 4)
    var accumulator: UInt32 = 0
    var bits = 0
    for sextet in sextets {
        accumulator = (accumulator << 6) | UInt32(sextet)
        bits += 6
        if bits >= 8 {
            bits -= 8
            output.append(UInt8(truncatingIfNeeded: accumulator >> UInt32(bits)))
        }
    }
    return output
}

private func base64Value(_ byte: UInt8) -> UInt8? {
    switch byte {
    case UInt8(ascii: "A") ... UInt8(ascii: "Z"): byte - UInt8(ascii: "A")
    case UInt8(ascii: "a") ... UInt8(ascii: "z"): byte - UInt8(ascii: "a") + 26
    case UInt8(ascii: "0") ... UInt8(ascii: "9"): byte - UInt8(ascii: "0") + 52
    case UInt8(ascii: "+"): 62
    case UInt8(ascii: "/"): 63
    default: nil
    }
}

private func rankedDocuments(_ value: JSONValue?, count: Int, limit: Int, status: Int) throws -> [RankedDocument] {
    guard let results = value?.arrayValue, !results.isEmpty, results.count <= limit else {
        throw CamlockError(.invalidResponse, statusCode: status)
    }
    var seen = Set<Int>()
    var ranked: [RankedDocument] = []
    for item in results {
        let object = item.objectValue
        guard let index = integerValue(object?["index"]), (0 ..< count).contains(index),
              seen.insert(index).inserted, let score = finiteFloat(object?["relevance_score"])
        else {
            throw CamlockError(.invalidResponse, statusCode: status)
        }
        ranked.append(RankedDocument(index: index, relevanceScore: score))
    }
    return ranked.enumerated()
        .sorted { left, right in
            left.element.relevanceScore > right.element.relevanceScore
                || (left.element.relevanceScore == right.element.relevanceScore && left.offset < right.offset)
        }
        .map(\.element)
}
