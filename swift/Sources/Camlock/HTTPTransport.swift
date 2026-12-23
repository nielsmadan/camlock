import Foundation
import os

public enum HTTPMethod: String, Sendable, Hashable {
    case get = "GET"
    case post = "POST"
    case delete = "DELETE"
}

public struct HTTPRequest: Sendable, Hashable, CustomStringConvertible, CustomDebugStringConvertible,
    CustomReflectable
{
    public let method: HTTPMethod
    public let url: URL
    public let headers: [String: String]
    public let body: Data?
    public let timeout: TimeInterval

    public init(
        method: HTTPMethod, url: URL, headers: [String: String] = [:], body: Data? = nil, timeout: TimeInterval,
    ) {
        self.method = method
        self.url = url
        self.headers = headers
        self.body = body
        self.timeout = timeout
    }

    public var description: String {
        "HTTPRequest(\(method.rawValue) \(url.absoluteString), headers: <redacted>, body: <redacted>)"
    }

    public var debugDescription: String {
        description
    }

    public var customMirror: Mirror {
        Mirror(
            self,
            children: ["method": method, "url": url, "timeout": timeout],
            displayStyle: .struct,
        )
    }
}

public struct HTTPResponse: Sendable, Hashable {
    public let statusCode: Int
    public let headers: [String: String]
    public let body: Data
    public let bodyRejected: Bool

    public init(statusCode: Int, headers: [String: String] = [:], body: Data = Data(), bodyRejected: Bool = false) {
        self.statusCode = statusCode
        self.headers = headers
        self.body = body
        self.bodyRejected = bodyRejected
    }
}

public protocol HTTPTransport: Sendable {
    func send(_ request: HTTPRequest) async throws -> HTTPResponse
}

let maxResponseBodyBytes = 16 * 1024 * 1024
let maxURLLength = 65536
private let maxTransportTimeout: TimeInterval = 1e9

func asciiCaseInsensitiveEqual(_ left: String, _ right: String) -> Bool {
    let lower = { (byte: UInt8) in
        (UInt8(ascii: "A") ... UInt8(ascii: "Z")).contains(byte) ? byte | 0x20 : byte
    }
    return left.utf8.map(lower).elementsEqual(right.utf8.map(lower))
}

func headerValues(_ name: String, in headers: [String: String]) -> [String] {
    headers.keys
        .filter { asciiCaseInsensitiveEqual($0, name) }
        .sorted { $0.utf8.lexicographicallyPrecedes($1.utf8) }
        .compactMap { headers[$0] }
}

func hasIdentityContentEncoding(_ headers: [String: String]) -> Bool {
    headerValues("Content-Encoding", in: headers)
        .flatMap { $0.split(separator: ",", omittingEmptySubsequences: false) }
        .allSatisfy { asciiCaseInsensitiveEqual(stripUnicodeWhitespace(String($0)), "identity") }
}

func retryAfter(_ headers: [String: String]) -> Double? {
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

private func isRetryAfterLexeme(_ text: String) -> Bool {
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

private func isUnreservedASCII(_ byte: UInt8) -> Bool {
    switch byte {
    case UInt8(ascii: "A") ... UInt8(ascii: "Z"), UInt8(ascii: "a") ... UInt8(ascii: "z"),
         UInt8(ascii: "0") ... UInt8(ascii: "9"), UInt8(ascii: "-"), UInt8(ascii: "."), UInt8(ascii: "_"),
         UInt8(ascii: "~"):
        true
    default:
        false
    }
}

private func percentEncode(_ text: String, safe: (UInt8) -> Bool, spaceAsPlus: Bool) -> String {
    let hex = Array("0123456789ABCDEF".utf8)
    var encoded: [UInt8] = []
    encoded.reserveCapacity(text.utf8.count)
    for byte in text.utf8 {
        if safe(byte) {
            encoded.append(byte)
        } else if spaceAsPlus, byte == UInt8(ascii: " ") {
            encoded.append(UInt8(ascii: "+"))
        } else {
            encoded += [UInt8(ascii: "%"), hex[Int(byte >> 4)], hex[Int(byte & 0x0F)]]
        }
    }
    return String(decoding: encoded, as: Unicode.ASCII.self)
}

func percentEncodeModelPath(_ path: String) -> String {
    percentEncode(
        path,
        safe: { isUnreservedASCII($0) || $0 == UInt8(ascii: "/") || $0 == UInt8(ascii: ":") },
        spaceAsPlus: false,
    )
}

func percentEncodeQueryValue(_ value: String) -> String {
    percentEncode(value, safe: isUnreservedASCII, spaceAsPlus: true)
}

func requestURL(base: String, path: String, query: [(name: String, value: String)] = []) throws -> URL {
    let address = base + "/" + percentEncodeModelPath(path)
    let queryText = query
        .map { percentEncodeQueryValue($0.name) + "=" + percentEncodeQueryValue($0.value) }
        .joined(separator: "&")
    guard address.utf8.count <= maxURLLength, queryText.utf8.count <= maxURLLength,
          let url = URL(string: query.isEmpty ? address : address + "?" + queryText)
    else {
        throw CamlockError(.invalidRequest)
    }
    return url
}

public final class URLSessionTransport: HTTPTransport, Sendable {
    private let session: URLSession
    private let delegate: SessionDelegate

    public init() {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.httpCookieStorage = nil
        configuration.httpShouldSetCookies = false
        configuration.httpCookieAcceptPolicy = .never
        configuration.urlCache = nil
        configuration.urlCredentialStorage = nil
        configuration.requestCachePolicy = .reloadIgnoringLocalCacheData
        configuration.waitsForConnectivity = false
        configuration.connectionProxyDictionary = [:]
        configuration.httpAdditionalHeaders = ["User-Agent": "camlock-swift", "Accept-Language": "*"]
        let delegate = SessionDelegate()
        self.delegate = delegate
        session = URLSession(configuration: configuration, delegate: delegate, delegateQueue: nil)
    }

    deinit {
        session.finishTasksAndInvalidate()
    }

    public func send(_ request: HTTPRequest) async throws -> HTTPResponse {
        try Task.checkCancellation()
        guard request.timeout > 0 else {
            throw CamlockError(.invalidRequest)
        }
        var urlRequest = URLRequest(url: request.url)
        urlRequest.httpMethod = request.method.rawValue
        urlRequest.httpBody = request.body
        urlRequest.timeoutInterval = min(request.timeout, maxTransportTimeout)
        urlRequest.cachePolicy = .reloadIgnoringLocalCacheData
        urlRequest.httpShouldHandleCookies = false
        for (name, value) in request.headers {
            urlRequest.setValue(value, forHTTPHeaderField: name)
        }
        let task = session.dataTask(with: urlRequest)
        // Cancel only once the continuation is registered, so the delegate callback is never dropped.
        let gate = OSAllocatedUnfairLock(initialState: (registered: false, cancelled: false))
        do {
            return try await withTaskCancellationHandler {
                try await withCheckedThrowingContinuation { continuation in
                    delegate.register(task, continuation: continuation)
                    let cancelled = gate.withLock { state in
                        state.registered = true
                        return state.cancelled
                    }
                    if cancelled || Task.isCancelled {
                        task.cancel()
                    }
                    task.resume()
                }
            } onCancel: {
                let registered = gate.withLock { state in
                    state.cancelled = true
                    return state.registered
                }
                if registered {
                    task.cancel()
                }
            }
        } catch {
            if Task.isCancelled {
                throw CancellationError()
            }
            throw transportError(error)
        }
    }
}

private func transportError(_ error: any Error) -> CamlockError {
    if let error = error as? CamlockError {
        return error
    }
    switch (error as? URLError)?.code {
    case .timedOut?: return CamlockError(.timeout)
    case .cannotDecodeContentData?, .cannotDecodeRawData?: return CamlockError(.invalidResponse)
    default: return CamlockError(.networkError)
    }
}

private struct TaskState: Sendable {
    let continuation: CheckedContinuation<HTTPResponse, any Error>
    var statusCode: Int?
    var headers: [String: String] = [:]
    var body = Data()
}

private final class SessionDelegate: NSObject, URLSessionDataDelegate, Sendable {
    private let states = OSAllocatedUnfairLock(initialState: [Int: TaskState]())

    func register(_ task: URLSessionTask, continuation: CheckedContinuation<HTTPResponse, any Error>) {
        states.withLock { $0[task.taskIdentifier] = TaskState(continuation: continuation) }
    }

    private func take(_ task: URLSessionTask) -> TaskState? {
        states.withLock { $0.removeValue(forKey: task.taskIdentifier) }
    }

    private func reject(_ task: URLSessionTask) {
        guard let state = take(task) else {
            return
        }
        task.cancel()
        state.continuation.resume(returning: HTTPResponse(
            statusCode: state.statusCode ?? 0, headers: state.headers, bodyRejected: true,
        ))
    }

    func urlSession(
        _: URLSession, task _: URLSessionTask, willPerformHTTPRedirection _: HTTPURLResponse,
        newRequest _: URLRequest, completionHandler: @escaping @Sendable (URLRequest?) -> Void,
    ) {
        completionHandler(nil)
    }

    func urlSession(
        _: URLSession, dataTask: URLSessionDataTask, didReceive response: URLResponse,
        completionHandler: @escaping @Sendable (URLSession.ResponseDisposition) -> Void,
    ) {
        guard let response = response as? HTTPURLResponse else {
            if let state = take(dataTask) {
                state.continuation.resume(throwing: CamlockError(.invalidResponse))
            }
            completionHandler(.cancel)
            return
        }
        let headers = response.allHeaderFields.reduce(into: [String: String]()) { headers, field in
            if let name = field.key as? String, let value = field.value as? String {
                headers[name] = value
            }
        }
        let accepted = hasIdentityContentEncoding(headers) && response.expectedContentLength <= maxResponseBodyBytes
        let tracked = states.withLock { states in
            states[dataTask.taskIdentifier]?.statusCode = response.statusCode
            states[dataTask.taskIdentifier]?.headers = headers
            states[dataTask.taskIdentifier]?.body = Data()
            return states[dataTask.taskIdentifier] != nil
        }
        guard tracked, accepted else {
            reject(dataTask)
            completionHandler(.cancel)
            return
        }
        completionHandler(.allow)
    }

    func urlSession(_: URLSession, dataTask: URLSessionDataTask, didReceive data: Data) {
        let withinLimit = states.withLock { states in
            guard var state = states[dataTask.taskIdentifier] else {
                return true
            }
            guard state.body.count + data.count <= maxResponseBodyBytes else {
                return false
            }
            states[dataTask.taskIdentifier] = nil
            state.body.append(data)
            states[dataTask.taskIdentifier] = state
            return true
        }
        if !withinLimit {
            reject(dataTask)
        }
    }

    func urlSession(_: URLSession, task: URLSessionTask, didCompleteWithError error: (any Error)?) {
        guard let state = take(task) else {
            return
        }
        if let error, let statusCode = state.statusCode {
            let successful = (200 ..< 300).contains(statusCode)
            state.continuation.resume(throwing: CamlockError(
                transportError(error).code,
                statusCode: statusCode,
                retryAfter: successful ? nil : retryAfter(state.headers),
            ))
        } else if let error {
            state.continuation.resume(throwing: error)
        } else if let statusCode = state.statusCode {
            state.continuation.resume(returning: HTTPResponse(
                statusCode: statusCode, headers: state.headers, body: state.body,
            ))
        } else {
            state.continuation.resume(throwing: CamlockError(.invalidResponse))
        }
    }
}
