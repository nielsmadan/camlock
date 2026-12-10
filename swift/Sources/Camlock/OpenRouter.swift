import Foundation

struct OpenRouterResult: Sendable {
    let object: JSONObject
    let status: Int
}

struct OpenRouterCall: Sendable {
    let apiKey: String
    let model: String
    let timeout: TimeInterval
    let privacy: Privacy
}

struct OpenRouter: Sendable {
    static let apiURL = "https://openrouter.ai/api"
    static let connectionTimeout: TimeInterval = 10

    let transport: any HTTPTransport
    let limits: ValidationLimits

    init(transport: any HTTPTransport, limits: ValidationLimits = .standard) {
        self.transport = transport
        self.limits = limits
    }

    func request(
        apiKey: String?, method: HTTPMethod, path: String, timeout: TimeInterval,
        payload: JSONObject? = nil, query: [(name: String, value: String)] = [],
        floatMode: JSONFloatMode = .finite, isEmbeddedError: (@Sendable (JSONObject) -> Bool)? = nil,
    ) async throws -> OpenRouterResult {
        let request = try Self.makeRequest(
            apiKey: apiKey, method: method, path: path, timeout: timeout, payload: payload, query: query,
        )
        let response = try await send(request, apiKey: apiKey)
        let status = response.statusCode
        let result = Self.readBody(response).flatMap { JSONCodec.readObject($0, floatMode: floatMode) }
        let successful = (200 ..< 300).contains(status)
        var details = nonNull(result?["error"])
        if details != nil, successful, let result, let isEmbeddedError, !isEmbeddedError(result) {
            details = nil
        }
        if !successful || details != nil {
            let retryAfter = successful ? nil : Self.retryAfter(response.headers)
            throw Self.failure(status: status, details: details, retryAfter: retryAfter, apiKey: apiKey)
        }
        guard let result else {
            throw CamlockError(.invalidResponse, statusCode: status)
        }
        return OpenRouterResult(object: result, status: status)
    }

    private static func failure(
        status: Int, details: JSONValue?, retryAfter: Double?, apiKey: String?,
    ) -> CamlockError {
        let failure = providerError(status: status, details: details, retryAfter: retryAfter)
        if apiKey == nil, keyErrors.contains(failure.code) {
            return CamlockError(.providerError, statusCode: status, retryAfter: retryAfter)
        }
        return failure
    }

    private func send(_ request: HTTPRequest, apiKey: String?) async throws -> HTTPResponse {
        do {
            return try await transport.send(request)
        } catch is CancellationError {
            throw CancellationError()
        } catch where Task.isCancelled {
            throw CancellationError()
        } catch let error as CamlockError {
            guard let status = error.statusCode else {
                throw CamlockError(error.code)
            }
            guard (200 ..< 300).contains(status) else {
                throw Self.failure(status: status, details: nil, retryAfter: error.retryAfter, apiKey: apiKey)
            }
            throw CamlockError(error.code, statusCode: status)
        } catch let error as URLError where error.code == .timedOut {
            throw CamlockError(.timeout)
        } catch {
            throw CamlockError(.networkError)
        }
    }

    private static func makeRequest(
        apiKey: String?, method: HTTPMethod, path: String, timeout: TimeInterval,
        payload: JSONObject? = nil, query: [(name: String, value: String)] = [],
    ) throws -> HTTPRequest {
        var headers = ["Accept": "application/json", "Accept-Encoding": "identity"]
        if let apiKey {
            headers["Authorization"] = "Bearer \(apiKey)"
        }
        let url = try requestURL(base: apiURL, path: path, query: query)
        var body: Data?
        if let payload {
            guard let encoded = try? JSONCodec.encodeObject(payload) else {
                throw CamlockError(.invalidRequest)
            }
            headers["Content-Type"] = "application/json"
            body = encoded
        }
        return HTTPRequest(method: method, url: url, headers: headers, body: body, timeout: timeout)
    }

    static func readBody(_ response: HTTPResponse) -> Data? {
        guard !response.bodyRejected, response.body.count <= maxResponseBodyBytes,
              hasIdentityContentEncoding(response.headers)
        else {
            return nil
        }
        return response.body
    }

    static func retryAfter(_ headers: [String: String]) -> Double? {
        let values = headerValues("Retry-After", in: headers)
        guard !values.isEmpty else {
            return nil
        }
        let text = stripUnicodeWhitespace(values.joined(separator: ", "))
        guard isRetryAfterLexeme(text), let seconds = Double(text), seconds.isFinite else {
            return nil
        }
        return seconds
    }

    private static func isRetryAfterLexeme(_ text: String) -> Bool {
        let bytes = Array(text.utf8)
        let integer = bytes.prefix(while: isASCIIDigit)
        guard !integer.isEmpty else {
            return false
        }
        let rest = bytes.dropFirst(integer.count)
        guard let dot = rest.first else {
            return true
        }
        let fraction = rest.dropFirst()
        return dot == UInt8(ascii: ".") && !fraction.isEmpty && fraction.allSatisfy(isASCIIDigit)
    }

    static func providerError(status: Int, details: JSONValue?, retryAfter: Double? = nil) -> CamlockError {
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

    static func responseModel(_ result: JSONObject, status: Int) throws -> String {
        guard let model = result["model"]?.stringValue, !isBlank(model) else {
            throw CamlockError(.invalidResponse, statusCode: status)
        }
        return model
    }

    static func usage(_ result: JSONObject, promptField: String, completionField: String?) -> Usage? {
        guard case let .object(usage)? = result["usage"] else {
            return nil
        }
        var completion: Int?
        var reasoning: Int?
        if let completionField {
            completion = nonnegativeInt(usage[completionField])
            if case let .object(details)? = usage["\(completionField)_details"] {
                reasoning = nonnegativeInt(details["reasoning_tokens"])
            }
        }
        return Usage(
            promptTokens: nonnegativeInt(usage[promptField]),
            completionTokens: completion,
            reasoningTokens: reasoning,
            cost: nonnegativeFloat(usage["cost"]),
        )
    }

    static func completionUsage(_ result: JSONObject) -> Usage? {
        usage(result, promptField: "prompt_tokens", completionField: "completion_tokens")
    }
}

let keyErrors: Set<ErrorCode> = [.keyRejected, .forbidden, .creditsRequired]

let statusErrors: [Int: ErrorCode] = [
    400: .invalidRequest,
    401: .keyRejected,
    402: .creditsRequired,
    403: .forbidden,
    408: .timeout,
    422: .invalidRequest,
    429: .rateLimited,
    504: .timeout,
]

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

func exactLookup<Value>(_ table: [ExactString: Value], _ key: String) -> Value? {
    table[ExactString(key)]
}

func orderedObject(_ entries: [(String, JSONValue)]) -> JSONObject {
    JSONObject(collecting: entries.map { JSONObject.Entry(key: $0.0, value: $0.1) })
}

func isASCIIDigit(_ byte: UInt8) -> Bool {
    (UInt8(ascii: "0") ... UInt8(ascii: "9")).contains(byte)
}

func isExactString(_ value: JSONValue?, _ expected: String) -> Bool {
    value?.stringValue.map { exactEqual($0, expected) } ?? false
}

func nonNull(_ value: JSONValue?) -> JSONValue? {
    guard let value, value != .null else {
        return nil
    }
    return value
}

func isPresent(_ value: JSONValue?) -> Bool {
    value.map { $0 != .null } ?? false
}

func isTruthy(_ value: JSONValue?) -> Bool {
    switch value {
    case nil, .null?: false
    case let .bool(flag)?: flag
    case let .number(number)?: number.doubleValue != 0
    case let .string(text)?: !text.isEmpty
    case let .array(items)?: !items.isEmpty
    case let .object(object)?: !object.isEmpty
    }
}

func integerValue(_ value: JSONValue?) -> Int? {
    guard case let .number(number)? = value, number.isIntegerLexeme else {
        return nil
    }
    return number.intValue
}

func nonnegativeInt(_ value: JSONValue?) -> Int? {
    integerValue(value).flatMap { $0 >= 0 ? $0 : nil }
}

func finiteFloat(_ value: JSONValue?) -> Double? {
    guard case let .number(number)? = value, number.doubleValue.isFinite else {
        return nil
    }
    return number.doubleValue
}

func nonnegativeFloat(_ value: JSONValue?) -> Double? {
    finiteFloat(value).flatMap { $0 >= 0 ? $0 : nil }
}

func nonblankString(_ value: JSONValue?) -> String? {
    value?.stringValue.flatMap { isBlank($0) ? nil : $0 }
}
