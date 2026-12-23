import Foundation

extension OpenRouter {
    func complete(
        _ call: ProviderCall, messages: [Message], schema: PreparedSchema?, reasoningEffort: ReasoningEffort?,
        maxTokens: Int?,
    ) async throws -> Completion {
        var payload = completionBody(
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
        let (actualModel, text) = try completionFields(
            result.object, status: result.status, errorMapper: Self.providerError,
        )
        var parsed: JSONObject?
        if let schema {
            parsed = try await validateStructuredOutput(
                text: text, schema: schema, statusCode: result.status, limits: limits,
            )
        }
        return Completion(
            provider: .openrouter, model: actualModel, text: text, parsed: parsed,
            usage: completionUsage(result.object),
        )
    }

    func decide(
        _ call: ProviderCall, state: String, questions: [(name: String, instructions: String)],
    ) async throws -> Decision {
        let questionPayload = orderedObject(questions.map { question in
            (question.name, .object(orderedObject([
                ("type", "noul"), ("instructions", .string(question.instructions)),
            ])))
        })
        let result = try await decisionRequest(call, state: state, questions: questionPayload)
        let actualModel = try responseModel(result.object, status: result.status)
        let answers = try decisionAnswers(
            result.object["answers"], names: questions.map(\.name), status: result.status,
        )
        return Decision(
            provider: .openrouter, model: actualModel, answers: answers,
            usage: usage(result.object, promptField: "input_tokens", completionField: "output_tokens"),
        )
    }

    func choose(
        _ call: ProviderCall, state: String, instructions: String, options: [ChoiceOption],
    ) async throws -> Choice {
        let criteria = orderedObject(options.map { ($0.name, .string($0.description)) })
        let question = orderedObject([
            ("type", "choice"), ("instructions", .string(instructions)), ("criteria", .object(criteria)),
        ])
        let result = try await decisionRequest(
            call, state: state, questions: orderedObject([("choice", .object(question))]),
        )
        let actualModel = try responseModel(result.object, status: result.status)
        let (winner, probabilities) = try choiceAnswer(
            result.object["answers"], options: options.map(\.name), status: result.status,
        )
        return Choice(
            provider: .openrouter, model: actualModel, winner: winner, probabilities: probabilities,
            usage: usage(result.object, promptField: "input_tokens", completionField: "output_tokens"),
        )
    }

    private func decisionRequest(
        _ call: ProviderCall, state: String, questions: JSONObject,
    ) async throws -> ProviderResult {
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
        _ call: ProviderCall, texts: [String], dimensions: Int?, inputType: String?,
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
        let actualModel = try responseModel(result.object, status: result.status)
        let vectors = try embeddingVectors(
            result.object["data"], count: texts.count, dimensions: dimensions, status: result.status,
        )
        return Embeddings(
            provider: .openrouter, model: actualModel, vectors: vectors, dimensions: vectors[0].count,
            usage: usage(result.object, promptField: "prompt_tokens", completionField: nil),
        )
    }

    func rerank(
        _ call: ProviderCall, query: String, documents: [String], topN: Int?,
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
        let actualModel = try responseModel(result.object, status: result.status)
        let ranked = try rankedDocuments(
            result.object["results"], count: documents.count, limit: limit, status: result.status,
        )
        return Ranking(
            provider: .openrouter, model: actualModel, results: ranked,
            usage: usage(result.object, promptField: "total_tokens", completionField: nil),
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
