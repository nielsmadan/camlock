import Foundation

private let requestyStatusErrors: [Int: ErrorCode] = statusErrors.merging([413: .invalidRequest]) { _, new in new }

private let requestyAPIKinds: [ExactString: RequestKind] = [
    ExactString("chat"): .completion,
    ExactString("embedding"): .embedding,
]

struct Requesty: Sendable {
    static let apiURL = "https://router.requesty.ai/v1"

    let http: ProviderHTTP
    let limits: ValidationLimits

    init(transport: any HTTPTransport, limits: ValidationLimits = .standard) {
        http = ProviderHTTP(transport: transport, apiURL: Self.apiURL, errorMapper: Self.providerError)
        self.limits = limits
    }

    @Sendable static func providerError(status: Int, details _: JSONValue?, retryAfter: Double? = nil) -> CamlockError {
        CamlockError(requestyStatusErrors[status] ?? .providerError, statusCode: status, retryAfter: retryAfter)
    }

    func verifyKey(_ apiKey: String) async throws {
        let result: ProviderResult
        do {
            result = try await http.request(
                apiKey: apiKey, method: .get, path: "models", timeout: providerConnectionTimeout,
            )
        } catch let error as CamlockError where error.code == .forbidden {
            throw CamlockError(.keyRejected, statusCode: error.statusCode, retryAfter: error.retryAfter)
        }
        _ = try http.dataList(result)
    }

    func modelInfo(model: String, timeout: TimeInterval, privacy _: Privacy) async throws -> ModelInfo {
        let result = try await http.request(apiKey: nil, method: .get, path: "models", timeout: timeout)
        for item in try http.dataList(result) {
            if case let .object(entry) = item, isExactString(entry["id"], model) {
                return catalogEntry(entry, modelID: model)
            }
        }
        throw CamlockError(.invalidTask)
    }

    func listModels(kind: RequestKind, privacy: Privacy, timeout: TimeInterval) async throws -> [ModelInfo] {
        switch privacy {
        case .noTraining: throw CamlockError(.invalidRequest)
        case .zdr: return []
        case .standard: break
        }
        let result = try await http.request(apiKey: nil, method: .get, path: "models", timeout: timeout)
        var models: [ModelInfo] = []
        for item in try http.dataList(result) {
            guard case let .object(entry) = item, let modelID = nonblankString(entry["id"]) else {
                continue
            }
            let info = catalogEntry(entry, modelID: modelID)
            if info.requestKinds.contains(kind) {
                models.append(info)
            }
        }
        return models
    }

    func complete(
        _ call: ProviderCall, messages: [Message], schema: PreparedSchema?, reasoningEffort: ReasoningEffort?,
        maxTokens: Int?,
    ) async throws -> Completion {
        guard call.privacy == .standard else {
            throw CamlockError(.invalidRequest)
        }
        var payload = completionBody(
            model: call.model, messages: messages, schema: schema, reasoningEffort: nil, maxTokens: maxTokens,
        )
        if let reasoningEffort {
            let effort = reasoningEffort == .minimal ? "min" : reasoningEffort.rawValue
            payload.append(("reasoning_effort", .string(effort)))
        }
        let result = try await http.request(
            apiKey: call.apiKey, method: .post, path: "chat/completions", timeout: call.timeout,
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
            provider: .requesty, model: actualModel, text: text, parsed: parsed,
            usage: completionUsage(result.object),
        )
    }

    func embed(
        _ call: ProviderCall, texts: [String], dimensions: Int?, inputType: String?,
    ) async throws -> Embeddings {
        guard call.privacy == .standard else {
            throw CamlockError(.invalidRequest)
        }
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
        let result = try await http.request(
            apiKey: call.apiKey, method: .post, path: "embeddings", timeout: call.timeout,
            payload: orderedObject(payload),
        )
        let actualModel = try responseModel(result.object, status: result.status)
        let vectors = try embeddingVectors(
            result.object["data"], count: texts.count, dimensions: dimensions, status: result.status,
        )
        return Embeddings(
            provider: .requesty, model: actualModel, vectors: vectors, dimensions: vectors[0].count,
            usage: usage(result.object, promptField: "prompt_tokens", completionField: nil),
        )
    }
}

private func isZeroThreshold(_ value: JSONValue?) -> Bool {
    guard case let .number(number)? = value else {
        return false
    }
    return number.isIntegerLexeme && exactEqual(number.lexeme, "0")
}

private func requestyPricing(_ value: JSONValue?) -> ModelPricing {
    let tier = value?.arrayValue?.compactMap(\.objectValue)
        .first { isZeroThreshold($0["prompt_tokens_threshold"]) }
    return ModelPricing(
        prompt: numericOrStringPrice(tier?["input_price"]),
        completion: numericOrStringPrice(tier?["output_price"]),
        request: nil,
        inputCacheRead: numericOrStringPrice(tier?["cached_price"]),
        inputCacheWrite: numericOrStringPrice(tier?["caching_price"]),
    )
}

private func supportsRequestyStructuredOutput(_ entry: JSONObject) -> Bool {
    let flag = entry["supports_structured_output"] == .bool(true)
    let listed = entry["supported_parameters"]?.arrayValue?
        .contains { isExactString($0, "structured_outputs") } ?? false
    return flag || listed
}

private func catalogEntry(_ entry: JSONObject, modelID: String) -> ModelInfo {
    let kind = entry["api"]?.stringValue.flatMap { exactLookup(requestyAPIKinds, $0) }
    return ModelInfo(
        provider: .requesty,
        model: modelID,
        name: nonblankString(entry["name"]),
        contextLength: integerValue(entry["context_window"]).flatMap { $0 > 0 ? $0 : nil },
        pricing: requestyPricing(entry["pricing"]),
        requestKinds: kind.map { [$0] } ?? [],
        structuredOutput: supportsRequestyStructuredOutput(entry),
        zdrAvailable: false,
    )
}
