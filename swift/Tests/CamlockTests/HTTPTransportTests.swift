@testable import Camlock
import Foundation
import os
import Testing

private let gzipEmptyObject = Data([
    31, 139, 8, 0, 0, 0, 0, 0, 2, 19, 171, 174, 5, 0, 67, 191, 166, 163, 2, 0, 0, 0,
])

private func get(_ url: URL, timeout: TimeInterval = 10) -> HTTPRequest {
    HTTPRequest(method: .get, url: url, headers: ["Accept": "application/json"], timeout: timeout)
}

struct HTTPTransportTests {
    @Test func sendsRequestAndReturnsResponse() async throws {
        let server = try LoopbackHTTPServer { _, connection in
            connection.respond(
                status: "200 OK",
                headers: [("Content-Type", "application/json"), ("X-Camlock-Test", "yes")],
                body: Data(#"{"ok":true}"#.utf8),
            )
        }
        let body = Data(#"{"model":"m"}"#.utf8)
        let request = HTTPRequest(
            method: .post,
            url: server.url("/api/v1/chat/completions"),
            headers: [
                "Accept": "application/json", "Accept-Encoding": "identity",
                "Authorization": "Bearer sk-or-v1-secret", "Content-Type": "application/json",
            ],
            body: body,
            timeout: 10,
        )
        let response = try await URLSessionTransport().send(request)
        #expect(response.statusCode == 200)
        #expect(response.body == Data(#"{"ok":true}"#.utf8))
        #expect(!response.bodyRejected)
        #expect(headerValues("x-camlock-test", in: response.headers) == ["yes"])
        let recorded = try #require(server.requests.first)
        #expect(recorded.method == "POST")
        #expect(recorded.target == "/api/v1/chat/completions")
        #expect(recorded.header("Accept") == "application/json")
        #expect(recorded.header("Accept-Encoding") == "identity")
        #expect(recorded.header("Authorization") == "Bearer sk-or-v1-secret")
        #expect(recorded.body == body)
    }

    @Test(arguments: ["DELETE", "GET"])
    func sendsMethod(method: String) async throws {
        let server = try LoopbackHTTPServer { _, connection in
            connection.respond(status: "204 No Content")
        }
        let request = try HTTPRequest(method: #require(HTTPMethod(rawValue: method)), url: server.url, timeout: 10)
        let response = try await URLSessionTransport().send(request)
        #expect(response.statusCode == 204)
        #expect(response.body.isEmpty)
        #expect(server.requests.first?.method == method)
    }

    @Test func returnsRedirectWithoutFollowing() async throws {
        let server = try LoopbackHTTPServer { request, connection in
            if request.target == "/start" {
                connection.respond(status: "302 Found", headers: [("Location", "/final")], body: Data("{}".utf8))
            } else {
                connection.respond(status: "200 OK", body: Data("{}".utf8))
            }
        }
        let response = try await URLSessionTransport().send(get(server.url("/start")))
        #expect(response.statusCode == 302)
        #expect(headerValues("Location", in: response.headers) == ["/final"])
        #expect(server.requests.map(\.target) == ["/start"])
    }

    @Test func abortsStreamingBodyOverLimit() async throws {
        let sent = OSAllocatedUnfairLock(initialState: (bytes: 0, done: false))
        let server = try LoopbackHTTPServer { _, connection in
            connection.write("HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/json\r\n\r\n")
            let chunk = Data(repeating: 0x20, count: 65536)
            while sent.withLock({ $0.bytes }) < 128 * 1024 * 1024, connection.write(chunk) {
                sent.withLock { $0.bytes += chunk.count }
            }
            sent.withLock { $0.done = true }
        }
        let response = try await URLSessionTransport().send(get(server.url))
        #expect(response.statusCode == 200)
        #expect(response.bodyRejected)
        #expect(response.body.isEmpty)
        try await waitUntil { sent.withLock { $0.done } }
        let state = sent.withLock { $0 }
        #expect(state.done)
        #expect(state.bytes > maxResponseBodyBytes)
        #expect(state.bytes < 64 * 1024 * 1024)
    }

    @Test func acceptsBodyAtLimit() async throws {
        let body = Data(repeating: 0x20, count: maxResponseBodyBytes)
        let server = try LoopbackHTTPServer { _, connection in
            connection.write("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n")
            connection.write(body)
        }
        let response = try await URLSessionTransport().send(get(server.url, timeout: 30))
        #expect(!response.bodyRejected)
        #expect(response.body.count == maxResponseBodyBytes)
    }

    @Test func rejectsDeclaredLengthOverLimitBeforeBody() async throws {
        let server = try LoopbackHTTPServer { _, connection in
            connection.respond(
                status: "200 OK",
                headers: [("Content-Type", "application/json")],
                body: Data(repeating: 0x20, count: 4096),
                contentLength: maxResponseBodyBytes + 1,
            )
            Thread.sleep(forTimeInterval: 10)
        }
        let started = ContinuousClock.now
        let response = try await URLSessionTransport().send(get(server.url))
        #expect(response.bodyRejected)
        #expect(response.body.isEmpty)
        #expect(ContinuousClock.now - started < .seconds(8))
    }

    @Test(arguments: ["gzip", "identity, gzip", "x-camlock", "", "identity,"])
    func rejectsNonIdentityContentEncoding(encoding: String) async throws {
        let server = try LoopbackHTTPServer { _, connection in
            connection.respond(
                status: "503 Service Unavailable",
                headers: [("Content-Encoding", encoding), ("Retry-After", "7")],
                body: gzipEmptyObject,
            )
        }
        let response = try await URLSessionTransport().send(get(server.url))
        #expect(response.statusCode == 503)
        #expect(response.bodyRejected)
        #expect(response.body.isEmpty)
        #expect(headerValues("Retry-After", in: response.headers) == ["7"])
    }

    @Test(arguments: ["identity", "IDENTITY", " Identity , identity "])
    func acceptsIdentityContentEncoding(encoding: String) async throws {
        let server = try LoopbackHTTPServer { _, connection in
            connection.respond(status: "200 OK", headers: [("Content-Encoding", encoding)], body: Data("{}".utf8))
        }
        let response = try await URLSessionTransport().send(get(server.url))
        #expect(!response.bodyRejected)
        #expect(response.body == Data("{}".utf8))
    }

    @Test func doesNotReplayCookies() async throws {
        let server = try LoopbackHTTPServer { _, connection in
            connection.respond(
                status: "200 OK",
                headers: [("Set-Cookie", "session=secret; Path=/"), ("Set-Cookie", "other=value; Path=/")],
                body: Data("{}".utf8),
            )
        }
        let transport = URLSessionTransport()
        _ = try await transport.send(get(server.url("/first")))
        _ = try await transport.send(get(server.url("/second")))
        let requests = server.requests
        #expect(requests.count == 2)
        #expect(requests.allSatisfy { $0.header("Cookie") == nil })
    }

    @Test func idleServerTimesOut() async throws {
        let server = try LoopbackHTTPServer { _, _ in
            Thread.sleep(forTimeInterval: 10)
        }
        let started = ContinuousClock.now
        await #expect(throws: CamlockError(.timeout)) {
            try await URLSessionTransport().send(get(server.url, timeout: 0.5))
        }
        #expect(ContinuousClock.now - started < .seconds(8))
    }

    @Test func stalledBodyKeepsStatusAndRetryAfter() async throws {
        let server = try LoopbackHTTPServer { request, connection in
            let status = request.target == "/limited" ? "429 Too Many Requests" : "200 OK"
            let headers = [("Content-Type", "application/json"), ("Retry-After", "3")]
            connection.respond(status: status, headers: headers, body: Data("{".utf8), contentLength: 64)
            Thread.sleep(forTimeInterval: 4)
        }
        await #expect(throws: CamlockError(.timeout, statusCode: 429, retryAfter: 3)) {
            try await URLSessionTransport().send(get(server.url("/limited"), timeout: 0.5))
        }
        await #expect(throws: CamlockError(.timeout, statusCode: 200)) {
            try await URLSessionTransport().send(get(server.url("/ok"), timeout: 0.5))
        }
    }

    @Test func droppedBodyKeepsStatus() async throws {
        let server = try LoopbackHTTPServer { _, connection in
            let headers = [("Content-Type", "application/json")]
            connection.respond(status: "200 OK", headers: headers, body: Data("{".utf8), contentLength: 64)
        }
        await #expect(throws: CamlockError(.networkError, statusCode: 200)) {
            try await URLSessionTransport().send(get(server.url))
        }
    }

    @Test func sendsNoIdentifyingHeaders() async throws {
        let server = try LoopbackHTTPServer { _, connection in
            connection.respond(status: "200 OK", body: Data("{}".utf8))
        }
        _ = try await URLSessionTransport().send(get(server.url))
        let recorded = try #require(server.requests.first)
        #expect(recorded.header("User-Agent") == "camlock-swift")
        #expect(recorded.header("Accept-Language") == "*")
    }

    @Test func cancellationThrowsCancellationError() async throws {
        let server = try LoopbackHTTPServer { _, _ in
            Thread.sleep(forTimeInterval: 12)
        }
        let transport = URLSessionTransport()
        let request = get(server.url, timeout: 60)
        let started = ContinuousClock.now
        let task = Task { try await transport.send(request) }
        try await waitUntil { !server.requests.isEmpty }
        #expect(server.requests.count == 1)
        task.cancel()
        await #expect(throws: CancellationError.self) {
            try await task.value
        }
        #expect(ContinuousClock.now - started < .seconds(10))
    }

    @Test func alreadyCancelledTaskSendsNothing() async throws {
        let server = try LoopbackHTTPServer { _, connection in
            connection.respond(status: "200 OK", body: Data("{}".utf8))
        }
        let transport = URLSessionTransport()
        let request = get(server.url)
        let task = Task {
            withUnsafeCurrentTask { $0?.cancel() }
            return try await transport.send(request)
        }
        await #expect(throws: CancellationError.self) {
            try await task.value
        }
        #expect(server.requests.isEmpty)
    }

    @Test func unreachableServerIsNetworkError() async throws {
        let server = try LoopbackHTTPServer { _, _ in }
        let url = server.url
        server.stop()
        await #expect(throws: CamlockError(.networkError)) {
            try await URLSessionTransport().send(get(url))
        }
    }

    @Test(arguments: [0, -1, -Double.infinity, Double.nan])
    func rejectsNonPositiveTimeout(timeout: Double) async throws {
        let url = try #require(URL(string: "http://127.0.0.1:9"))
        await #expect(throws: CamlockError(.invalidRequest)) {
            try await URLSessionTransport().send(get(url, timeout: timeout))
        }
    }

    @Test func extremeTimeoutIsClamped() async throws {
        let server = try LoopbackHTTPServer { _, connection in
            connection.respond(status: "200 OK", body: Data("{}".utf8))
        }
        let response = try await URLSessionTransport().send(get(server.url, timeout: .greatestFiniteMagnitude))
        #expect(response.statusCode == 200)
    }

    @Test func requestDescriptionsRedactHeadersAndBody() throws {
        let request = try HTTPRequest(
            method: .post,
            url: #require(URL(string: "https://openrouter.ai/api/v1/chat/completions")),
            headers: ["Authorization": "Bearer sk-or-v1-secret"],
            body: Data(#"{"messages":"private prompt"}"#.utf8),
            timeout: 60,
        )
        var dumped = ""
        dump(request, to: &dumped)
        let renderings = [String(describing: request), String(reflecting: request), "\(request)", dumped]
        for rendering in renderings {
            #expect(!rendering.contains("sk-or-v1-secret"))
            #expect(!rendering.contains("private prompt"))
            #expect(!rendering.contains("Authorization"))
        }
        #expect(String(describing: request).contains("POST https://openrouter.ai/api/v1/chat/completions"))
        #expect(Mirror(reflecting: request).children.map(\.label) == ["method", "url", "timeout"])
    }

    @Test func encodesModelPathLikePython() {
        #expect(percentEncodeModelPath("v1/model/openai/gpt-5:free") == "v1/model/openai/gpt-5:free")
        #expect(
            percentEncodeModelPath("v1/model/a+b c?#%~:\u{E9}/x_y.z")
                == "v1/model/a%2Bb%20c%3F%23%25~:%C3%A9/x_y.z",
        )
        #expect(percentEncodeModelPath("\u{1F600}") == "%F0%9F%98%80")
    }

    @Test func encodesQueryValuesLikePython() {
        #expect(percentEncodeQueryValue("a+b c/~\u{E9}*!") == "a%2Bb+c%2F~%C3%A9%2A%21")
        #expect(percentEncodeQueryValue("abc-._~XYZ019") == "abc-._~XYZ019")
        #expect(percentEncodeQueryValue("=&") == "%3D%26")
    }

    @Test func buildsRequestURL() throws {
        let base = "https://openrouter.ai/api"
        #expect(try requestURL(base: base, path: "v1/models").absoluteString == "https://openrouter.ai/api/v1/models")
        let url = try requestURL(
            base: base, path: "v1/batches/b 1/results", query: [("cursor", "a+b c"), ("limit", "5")],
        )
        #expect(url.absoluteString == "https://openrouter.ai/api/v1/batches/b%201/results?cursor=a%2Bb+c&limit=5")
    }

    @Test func capsURLLengthLikePython() throws {
        let base = "https://openrouter.ai/api"
        let room = maxURLLength - base.utf8.count - 1
        #expect(try requestURL(base: base, path: String(repeating: "a", count: room)).absoluteString.count == 65536)
        #expect(throws: CamlockError(.invalidRequest)) {
            try requestURL(base: base, path: String(repeating: "a", count: room + 1))
        }
        #expect(throws: CamlockError(.invalidRequest)) {
            try requestURL(base: base, path: String(repeating: "\u{E9}", count: room / 6 + 1))
        }
        let queryRoom = maxURLLength - "cursor=".count
        _ = try requestURL(base: base, path: "x", query: [("cursor", String(repeating: "b", count: queryRoom))])
        #expect(throws: CamlockError(.invalidRequest)) {
            try requestURL(base: base, path: "x", query: [("cursor", String(repeating: "b", count: queryRoom + 1))])
        }
        #expect(throws: CamlockError(.invalidRequest)) {
            try requestURL(base: base, path: "x", query: [("cursor", String(repeating: "+", count: queryRoom / 3 + 1))])
        }
    }

    @Test func identityContentEncodingMatchesPython() {
        #expect(hasIdentityContentEncoding([:]))
        #expect(hasIdentityContentEncoding(["content-encoding": "identity"]))
        #expect(hasIdentityContentEncoding(["Content-Encoding": "Identity, IDENTITY"]))
        #expect(!hasIdentityContentEncoding(["CONTENT-ENCODING": "gzip"]))
        #expect(!hasIdentityContentEncoding(["Content-Encoding": ""]))
        #expect(!hasIdentityContentEncoding(["Content-Encoding": "identity", "content-encoding": "br"]))
        #expect(!hasIdentityContentEncoding(["Content-Encoding": "identit\u{0130}"]))
    }
}
