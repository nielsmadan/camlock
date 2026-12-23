import Foundation

private let kindRoutes: [(kind: RequestKind, path: String, modality: String)] = [
    (.completion, "/api/v1/chat/completions", "text"),
    (.decision, "/api/alpha/decisions", "decisions"),
    (.embedding, "/api/v1/embeddings", "embeddings"),
    (.rerank, "/api/v1/rerank", "rerank"),
]

extension OpenRouter {
    func verifyKey(_ apiKey: String) async throws {
        _ = try await regularKeyData(apiKey, floatMode: .finite)
    }

    func keyStatus(_ apiKey: String) async throws -> KeyStatus {
        let data = try await regularKeyData(apiKey, floatMode: .overflowToInfinity)
        let remaining = data["limit"] == .null ? nil : finiteFloat(data["limit_remaining"]).map { max($0, 0) }
        return .keyLimit(KeyLimitStatus(
            provider: .openrouter,
            limit: nonnegativeFloat(data["limit"]),
            remaining: remaining,
            limitReset: nonblankString(data["limit_reset"]),
            usage: nonnegativeFloat(data["usage"]),
            expiresAt: nonblankString(data["expires_at"]),
        ))
    }

    private func regularKeyData(_ apiKey: String, floatMode: JSONFloatMode) async throws -> JSONObject {
        let result = try await request(
            apiKey: apiKey, method: .get, path: "v1/key", timeout: Self.connectionTimeout, floatMode: floatMode,
        )
        if case let .object(data)? = result.object["data"] {
            switch data["is_management_key"] {
            case .bool(true)?: throw CamlockError(.managementKey, statusCode: result.status)
            case .bool(false)?: return data
            default: break
            }
        }
        throw CamlockError(.invalidResponse, statusCode: result.status)
    }

    func modelInfo(model: String, timeout: TimeInterval, privacy: Privacy) async throws -> ModelInfo {
        let segments = exactSegments(model, separator: "/")
        guard !segments.contains(where: { $0.isEmpty || exactEqual($0, ".") || exactEqual($0, "..") }) else {
            throw CamlockError(.invalidTask)
        }
        let result: ProviderResult
        do {
            result = try await request(apiKey: nil, method: .get, path: "v1/model/\(model)", timeout: timeout)
        } catch let error as CamlockError where error.statusCode == 404 {
            throw CamlockError(.invalidTask, statusCode: 404, retryAfter: error.retryAfter)
        }
        guard case let .object(data)? = result.object["data"], let modelID = nonblankString(data["id"]) else {
            throw CamlockError(.invalidResponse, statusCode: result.status)
        }
        let zdr = try await zdrEndpoints(timeout: timeout)
        return catalogEntry(
            data, modelID: modelID, endpoints: endpointPaths(data) ?? [], requested: model,
            scope: CatalogScope(zdr: zdr, privacy: privacy),
        )
    }

    func listModels(kind: RequestKind, privacy: Privacy, timeout: TimeInterval) async throws -> [ModelInfo] {
        let zdrOnly: Bool
        switch privacy {
        case .noTraining: throw CamlockError(.invalidRequest)
        case .standard: zdrOnly = false
        case .zdr: zdrOnly = true
        }
        guard let route = kindRoutes.first(where: { $0.kind == kind }) else {
            throw CamlockError(.invalidRequest)
        }
        let result = try await request(
            apiKey: nil, method: .get, path: "v1/models", timeout: timeout,
            query: [(name: "output_modalities", value: route.modality)],
        )
        var entries: [(entry: JSONObject, modelID: String, endpoints: [String])] = []
        for item in try http.dataList(result) {
            guard case let .object(entry) = item, let modelID = nonblankString(entry["id"]),
                  let endpoints = endpointPaths(entry), endpoints.contains(where: { exactEqual($0, route.path) })
            else {
                continue
            }
            entries.append((entry, modelID, endpoints))
        }
        let scope = try await CatalogScope(zdr: zdrEndpoints(timeout: timeout), privacy: privacy)
        return entries
            .map {
                catalogEntry(
                    $0.entry,
                    modelID: $0.modelID,
                    endpoints: $0.endpoints,
                    requested: $0.modelID,
                    scope: scope,
                )
            }
            .filter { !zdrOnly || $0.zdrAvailable }
    }

    private func zdrEndpoints(timeout: TimeInterval) async throws -> [ExactString: Bool] {
        let result = try await request(apiKey: nil, method: .get, path: "v1/endpoints/zdr", timeout: timeout)
        var structured: [ExactString: Bool] = [:]
        for item in try http.dataList(result) {
            guard case let .object(entry) = item, entry["safety_retention"] == .bool(false),
                  let modelID = entry["model_id"]?.stringValue
            else {
                continue
            }
            let key = ExactString(modelID)
            structured[key] = (structured[key] ?? false) || supportsStructuredOutput(entry)
        }
        return structured
    }
}

private func supportsStructuredOutput(_ entry: JSONObject) -> Bool {
    entry["supported_parameters"]?.arrayValue?.contains { isExactString($0, "structured_outputs") } ?? false
}

private func endpointPaths(_ entry: JSONObject) -> [String]? {
    entry["endpoints"]?.arrayValue?.compactMap(\.stringValue)
}

private struct CatalogScope {
    let zdr: [ExactString: Bool]
    let privacy: Privacy
}

private func catalogEntry(
    _ entry: JSONObject, modelID: String, endpoints: [String], requested: String, scope: CatalogScope,
) -> ModelInfo {
    let zdrStructured = scope.zdr[ExactString(requested)]
    let zdrAvailable = exactEqual(modelID, requested) && zdrStructured != nil
    var structured = supportsStructuredOutput(entry)
    switch scope.privacy {
    case .zdr: structured = structured && zdrAvailable && zdrStructured == true
    case .standard, .noTraining: break
    }
    return ModelInfo(
        provider: .openrouter,
        model: modelID,
        name: nonblankString(entry["name"]),
        contextLength: integerValue(entry["context_length"]).flatMap { $0 > 0 ? $0 : nil },
        pricing: pricing(entry["pricing"]),
        requestKinds: Set(kindRoutes.filter { route in
            endpoints.contains { exactEqual($0, route.path) }
        }.map(\.kind)),
        structuredOutput: structured,
        zdrAvailable: zdrAvailable,
    )
}

private func pricing(_ value: JSONValue?) -> ModelPricing {
    let prices = value?.objectValue
    return ModelPricing(
        prompt: price(prices?["prompt"]),
        completion: price(prices?["completion"]),
        request: price(prices?["request"]),
        inputCacheRead: price(prices?["input_cache_read"]),
        inputCacheWrite: price(prices?["input_cache_write"]),
    )
}
