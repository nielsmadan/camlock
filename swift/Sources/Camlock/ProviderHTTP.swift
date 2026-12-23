import Foundation

let providerConnectionTimeout: TimeInterval = 10

typealias ErrorMapper = @Sendable (Int, JSONValue?, Double?) -> CamlockError

struct ProviderResult: Sendable {
    let object: JSONObject
    let status: Int
}

struct ProviderCall: Sendable {
    let apiKey: String
    let model: String
    let timeout: TimeInterval
    let privacy: Privacy
}

struct ProviderHTTP: Sendable {
    let transport: any HTTPTransport
    let apiURL: String
    let errorMapper: ErrorMapper

    func request(
        apiKey: String?, method: HTTPMethod, path: String, timeout: TimeInterval,
        payload: JSONObject? = nil, query: [(name: String, value: String)] = [],
        floatMode: JSONFloatMode = .finite, isEmbeddedError: (@Sendable (JSONObject) -> Bool)? = nil,
    ) async throws -> ProviderResult {
        let request = try makeRequest(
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
            let delay = successful ? nil : retryAfter(response.headers)
            throw failure(status: status, details: details, retryAfter: delay, apiKey: apiKey)
        }
        guard let result else {
            throw CamlockError(.invalidResponse, statusCode: status)
        }
        return ProviderResult(object: result, status: status)
    }

    func dataList(_ result: ProviderResult) throws -> [JSONValue] {
        guard let data = result.object["data"]?.arrayValue else {
            throw CamlockError(.invalidResponse, statusCode: result.status)
        }
        return data
    }

    private func failure(
        status: Int, details: JSONValue?, retryAfter: Double?, apiKey: String?,
    ) -> CamlockError {
        let error = errorMapper(status, details, retryAfter)
        if apiKey == nil, keyErrors.contains(error.code) {
            return CamlockError(.providerError, statusCode: status, retryAfter: retryAfter)
        }
        return error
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
                throw failure(status: status, details: nil, retryAfter: error.retryAfter, apiKey: apiKey)
            }
            throw CamlockError(error.code, statusCode: status)
        } catch let error as URLError where error.code == .timedOut {
            throw CamlockError(.timeout)
        } catch {
            throw CamlockError(.networkError)
        }
    }

    private func makeRequest(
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
