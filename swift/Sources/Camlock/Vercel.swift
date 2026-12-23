import Foundation

private let vercelStatusErrors: [Int: ErrorCode] = statusErrors.merging([413: .invalidRequest]) { _, new in new }

private let vercelTypeKinds: [ExactString: RequestKind] = [
    ExactString("language"): .completion,
    ExactString("embedding"): .embedding,
    ExactString("reranking"): .rerank,
]

struct Vercel: Sendable {
    static let apiURL = "https://ai-gateway.vercel.sh/v1"

    let http: ProviderHTTP
    let limits: ValidationLimits

    init(transport: any HTTPTransport, limits: ValidationLimits = .standard) {
        http = ProviderHTTP(transport: transport, apiURL: Self.apiURL, errorMapper: Self.providerError)
        self.limits = limits
    }

    @Sendable static func providerError(status: Int, details: JSONValue?, retryAfter: Double? = nil) -> CamlockError {
        var code = vercelStatusErrors[status] ?? .providerError
        if status == 400, case let .object(details)? = details,
           isExactString(details["type"], "no_zdr_providers_available")
        {
            code = .privacyUnavailable
        } else if (200 ..< 300).contains(status), case let .object(details)? = details,
                  let numericCode = integerValue(details["code"])
        {
            code = vercelStatusErrors[numericCode] ?? code
        }
        return CamlockError(code, statusCode: status, retryAfter: retryAfter)
    }

    func verifyKey(_ apiKey: String) async throws {
        _ = try await creditsStatus(apiKey)
    }

    func keyStatus(_ apiKey: String) async throws -> KeyStatus {
        try await .accountCredits(creditsStatus(apiKey))
    }

    private func creditsStatus(_ apiKey: String) async throws -> AccountCreditsStatus {
        let result = try await http.request(
            apiKey: apiKey, method: .get, path: "credits", timeout: providerConnectionTimeout,
            floatMode: .overflowToInfinity,
        )
        let rawBalance = creditNumber(result.object["balance"])
        let rawUsed = creditNumber(result.object["total_used"])
        let balance = rawBalance.map { max($0, 0) }
        let totalUsed = rawUsed.flatMap { $0 >= 0 ? $0 : nil }
        guard balance != nil || totalUsed != nil else {
            throw CamlockError(.invalidResponse, statusCode: result.status)
        }
        return AccountCreditsStatus(provider: .vercel, balance: balance, totalUsed: totalUsed)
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
        var payload = completionBody(
            model: call.model, messages: messages, schema: schema, reasoningEffort: reasoningEffort,
            maxTokens: maxTokens,
        )
        if let options = providerOptions(call.privacy) {
            payload.append(("providerOptions", options))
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
            provider: .vercel, model: actualModel, text: text, parsed: parsed,
            usage: completionUsage(result.object),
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
        if let options = providerOptions(call.privacy) {
            payload.append(("providerOptions", options))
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
            provider: .vercel, model: actualModel, vectors: vectors, dimensions: vectors[0].count,
            usage: usage(result.object, promptField: "prompt_tokens", completionField: nil),
        )
    }

    func rerank(
        _ call: ProviderCall, query: String, documents: [String], topN: Int?,
    ) async throws -> Ranking {
        let limit = topN.map { min($0, documents.count) } ?? documents.count
        var payload: [(String, JSONValue)] = [
            ("model", .string(call.model)), ("query", .string(query)),
            ("documents", .array(documents.map(JSONValue.string))), ("return_documents", false),
        ]
        if topN != nil {
            payload.append(("top_n", .number(JSONNumber(integer: limit))))
        }
        if let options = providerOptions(call.privacy) {
            payload.append(("providerOptions", options))
        }
        let result = try await http.request(
            apiKey: call.apiKey, method: .post, path: "rerank", timeout: call.timeout,
            payload: orderedObject(payload),
        )
        let actualModel = nonNull(result.object["model"]) == nil
            ? call.model
            : try responseModel(result.object, status: result.status)
        let ranked = try rankedDocuments(
            result.object["results"], count: documents.count, limit: limit, status: result.status,
        )
        return Ranking(
            provider: .vercel, model: actualModel, results: ranked,
            usage: usage(result.object, promptField: "total_tokens", completionField: nil),
        )
    }
}

private func providerOptions(_ privacy: Privacy) -> JSONValue? {
    switch privacy {
    case .standard: nil
    case .noTraining: .object(orderedObject([("gateway", .object(orderedObject([("disallowPromptTraining", true)])))]))
    case .zdr: .object(orderedObject([("gateway", .object(orderedObject([("zeroDataRetention", true)])))]))
    }
}

private func creditNumber(_ value: JSONValue?) -> Double? {
    let number: Double?
    if case let .string(text)? = value {
        guard isCreditDecimal(text) else {
            return nil
        }
        number = Double(text)
    } else {
        number = finiteFloat(value)
    }
    guard let number, number.isFinite else {
        return nil
    }
    return number == 0 ? 0 : number
}

private func isCreditDecimal(_ text: String) -> Bool {
    var bytes = ArraySlice(text.utf8)
    if bytes.first == UInt8(ascii: "-") {
        bytes = bytes.dropFirst()
    }
    let integer = bytes.prefix(while: isASCIIDigit)
    guard !integer.isEmpty else {
        return false
    }
    bytes = bytes.dropFirst(integer.count)
    if bytes.first == UInt8(ascii: ".") {
        let fraction = bytes.dropFirst().prefix(while: isASCIIDigit)
        guard !fraction.isEmpty else {
            return false
        }
        bytes = bytes.dropFirst(fraction.count + 1)
    }
    guard let marker = bytes.first else {
        return true
    }
    guard marker == UInt8(ascii: "e") || marker == UInt8(ascii: "E") else {
        return false
    }
    bytes = bytes.dropFirst()
    if bytes.first == UInt8(ascii: "+") || bytes.first == UInt8(ascii: "-") {
        bytes = bytes.dropFirst()
    }
    return !bytes.isEmpty && bytes.allSatisfy(isASCIIDigit)
}

private func vercelPricing(_ value: JSONValue?) -> ModelPricing {
    let prices = value?.objectValue
    return ModelPricing(
        prompt: price(prices?["input"]),
        completion: price(prices?["output"]),
        request: nil,
        inputCacheRead: price(prices?["input_cache_read"]),
        inputCacheWrite: price(prices?["input_cache_write"]),
    )
}

private func supportsVercelStructuredOutput(_ entry: JSONObject) -> Bool {
    let tagged = entry["tags"]?.arrayValue?.contains { isExactString($0, "structured-output") } ?? false
    let listed = entry["supported_parameters"]?.arrayValue?
        .contains { isExactString($0, "structured_outputs") } ?? false
    return tagged || listed
}

private func catalogEntry(_ entry: JSONObject, modelID: String) -> ModelInfo {
    let kind = entry["type"]?.stringValue.flatMap { exactLookup(vercelTypeKinds, $0) }
    return ModelInfo(
        provider: .vercel,
        model: modelID,
        name: nonblankString(entry["name"]),
        contextLength: integerValue(entry["context_window"]).flatMap { $0 > 0 ? $0 : nil },
        pricing: vercelPricing(entry["pricing"]),
        requestKinds: kind.map { [$0] } ?? [],
        structuredOutput: supportsVercelStructuredOutput(entry),
        zdrAvailable: false,
    )
}
