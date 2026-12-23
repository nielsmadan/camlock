import Foundation

struct OpenRouter: Sendable {
    static let apiURL = "https://openrouter.ai/api"
    static let connectionTimeout: TimeInterval = providerConnectionTimeout

    let http: ProviderHTTP
    let limits: ValidationLimits

    init(transport: any HTTPTransport, limits: ValidationLimits = .standard) {
        http = ProviderHTTP(transport: transport, apiURL: Self.apiURL, errorMapper: Self.providerError)
        self.limits = limits
    }

    func request(
        apiKey: String?, method: HTTPMethod, path: String, timeout: TimeInterval,
        payload: JSONObject? = nil, query: [(name: String, value: String)] = [],
        floatMode: JSONFloatMode = .finite, isEmbeddedError: (@Sendable (JSONObject) -> Bool)? = nil,
    ) async throws -> ProviderResult {
        try await http.request(
            apiKey: apiKey, method: method, path: path, timeout: timeout, payload: payload, query: query,
            floatMode: floatMode, isEmbeddedError: isEmbeddedError,
        )
    }

    @Sendable static func providerError(status: Int, details: JSONValue?, retryAfter: Double? = nil) -> CamlockError {
        var code = statusErrors[status] ?? .providerError
        guard case let .object(details)? = details else {
            return CamlockError(code, statusCode: status, retryAfter: retryAfter)
        }
        let successful = (200 ..< 300).contains(status)
        let numericCode = integerValue(details["code"])
        if let numericCode, successful {
            code = statusErrors[numericCode] ?? code
        }
        if case let .object(metadata)? = details["metadata"] {
            if let errorType = metadata["error_type"]?.stringValue {
                code = exactLookup(providerErrors, errorType) ?? code
            }
            if status == 404 || (successful && numericCode == 404),
               let step = metadata["failed_routing_step"]?.stringValue, exactEqual(step, "Filter by Data Policy")
            {
                code = .privacyUnavailable
            }
        }
        return CamlockError(code, statusCode: status, retryAfter: retryAfter)
    }

    static func routing(_ privacy: Privacy, requireParameters: Bool = false) -> JSONObject? {
        var entries: [(String, JSONValue)] = []
        if requireParameters {
            entries.append(("require_parameters", true))
        }
        switch privacy {
        case .noTraining: entries.append(("data_collection", "deny"))
        case .zdr: entries.append(("zdr", true))
        case .standard: break
        }
        return entries.isEmpty ? nil : orderedObject(entries)
    }
}

let providerErrors: [ExactString: ErrorCode] = [
    ExactString("authentication"): .keyRejected,
    ExactString("permission_denied"): .forbidden,
    ExactString("payment_required"): .creditsRequired,
    ExactString("rate_limit_exceeded"): .rateLimited,
    ExactString("timeout"): .timeout,
    ExactString("invalid_request"): .invalidRequest,
    ExactString("content_policy_violation"): .contentFiltered,
    ExactString("refusal"): .contentFiltered,
]
