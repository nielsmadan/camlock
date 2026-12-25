@testable import Camlock
import Foundation
import os
import Testing

let syntheticKey = "synthetic-sensitive-key"
let envName = "OPENROUTER_API_KEY"
let pinnedModel = "example/pinned-model-v2"
let servingModel = "example/serving-model-v2"
let envSettings = ConnectionSettings(provider: .openrouter, credentialSource: .environment)
let appSettings = ConnectionSettings(provider: .openrouter, credentialSource: .appKey)
let syntheticMessages = [
    Message(role: .system, content: "Keep it short."),
    Message(role: .user, content: "Synthetic prompt"),
]

func standardTasks() throws -> [ModelTask] {
    try [
        ModelTask(name: "summary", model: .level(.small)),
        ModelTask(name: "labels", model: .models([.openrouter: pinnedModel])),
    ]
}

final class MockTransport: HTTPTransport, Sendable {
    private let handler: @Sendable (HTTPRequest) throws -> HTTPResponse
    private let log = OSAllocatedUnfairLock<[HTTPRequest]>(initialState: [])

    init(_ handler: @escaping @Sendable (HTTPRequest) throws -> HTTPResponse) {
        self.handler = handler
    }

    convenience init(response: HTTPResponse) {
        self.init { _ in response }
    }

    static func rejecting() -> MockTransport {
        MockTransport { request in
            Issue.record("Unexpected request to \(request.url.absoluteString)")
            throw CamlockError(.networkError)
        }
    }

    var requests: [HTTPRequest] {
        log.withLock { $0 }
    }

    func send(_ request: HTTPRequest) async throws -> HTTPResponse {
        log.withLock { $0.append(request) }
        return try handler(request)
    }
}

final class RecordingStore: KeyStore, Sendable {
    enum Action: Equatable {
        case get
        case set(String)
    }

    private let state: OSAllocatedUnfairLock<(key: String?, actions: [Action])>
    private let failing: Bool

    init(_ key: String? = nil, failing: Bool = false) {
        state = OSAllocatedUnfairLock(initialState: (key, []))
        self.failing = failing
    }

    var actions: [Action] {
        state.withLock { $0.actions }
    }

    var key: String? {
        state.withLock { $0.key }
    }

    func setStoredKey(_ key: String?) {
        state.withLock { $0.key = key }
    }

    func getKey(for _: Provider) throws -> String? {
        try state.withLock { state in
            state.actions.append(.get)
            if failing {
                throw CocoaError(.fileReadUnknown)
            }
            return state.key
        }
    }

    func setKey(_ key: String, for _: Provider) throws {
        try state.withLock { state in
            state.actions.append(.set(key))
            if failing {
                throw CocoaError(.fileWriteUnknown)
            }
            state.key = key
        }
    }
}

func openRouterCases(_ section: String) throws -> [JSONObject] {
    let value = try #require(fixtureObject(named: "openrouter")[section]?.arrayValue)
    return try value.map { try #require($0.objectValue) }
}

func vercelCases(_ section: String) throws -> [JSONObject] {
    let value = try #require(fixtureObject(named: "vercel")[section]?.arrayValue)
    return try value.map { try #require($0.objectValue) }
}

func requestyCases(_ section: String) throws -> [JSONObject] {
    let value = try #require(fixtureObject(named: "requesty")[section]?.arrayValue)
    return try value.map { try #require($0.objectValue) }
}

func merged(_ base: JSONObject, _ extra: JSONObject) -> JSONObject {
    extra.reduce(base) { replacing($0, $1.key, with: $1.value) }
}

func expectPayload(
    _ request: HTTPRequest, _ expected: JSONObject, label: String, sourceLocation: SourceLocation = #_sourceLocation,
) throws {
    let payload = try sentPayload(request)
    #expect(jsonEquivalent(payload, .object(expected)), "\(label): \(payload)", sourceLocation: sourceLocation)
}

func parseRequestOptions(_ options: JSONObject) -> (ReasoningEffort?, Int?)? {
    var effort: ReasoningEffort?
    switch options["reasoning_effort"] {
    case nil, .null?: effort = nil
    case let .string(name)?:
        guard let value = exactCase(name, of: ReasoningEffort.self) else { return nil }
        effort = value
    default: return nil
    }
    switch options["max_output_tokens"] {
    case nil, .null?: return (effort, nil)
    case let value?:
        guard let tokens = integerValue(value) else { return nil }
        return (effort, tokens)
    }
}

func catalogInfo(_ expected: JSONObject, provider: Provider) throws -> ModelInfo {
    let pricing = try #require(expected["pricing"]?.objectValue)
    func decimal(_ field: String) -> Decimal? {
        pricing[field]?.stringValue.flatMap { Decimal(string: $0, locale: Locale(identifier: "en_US_POSIX")) }
    }
    let kinds = try #require(expected["request_kinds"]?.arrayValue).map {
        try #require($0.stringValue.flatMap(RequestKind.init(rawValue:)))
    }
    return try ModelInfo(
        provider: provider,
        model: #require(expected["model"]?.stringValue),
        name: expected["name"]?.stringValue,
        contextLength: integerValue(expected["context_length"]),
        pricing: ModelPricing(
            prompt: decimal("prompt"), completion: decimal("completion"), request: decimal("request"),
            inputCacheRead: decimal("input_cache_read"), inputCacheWrite: decimal("input_cache_write"),
        ),
        requestKinds: Set(kinds),
        structuredOutput: expected["structured_output"] == true,
        zdrAvailable: expected["zdr_available"] == true,
    )
}

func caseName(_ item: JSONObject) -> String {
    item["name"]?.stringValue ?? item["status"].map { "\($0)" } ?? "unnamed"
}

func jsonData(_ value: JSONValue) throws -> Data {
    try JSONCodec.encodeValue(value)
}

func fixtureResponse(_ item: JSONObject) throws -> HTTPResponse {
    let status = try #require(integerValue(item["status"]))
    var headers: [String: String] = [:]
    let fields: JSONObject = item["headers"]?.objectValue ?? [:]
    for entry in fields.entries {
        guard case let .string(value) = entry.value else {
            throw CamlockError(.invalidResponse)
        }
        headers[entry.key] = value
    }
    var body = Data()
    if let content = item["content"]?.stringValue {
        body = Data(content.utf8)
    } else if let json = item["body"], json != .null {
        body = try jsonData(json)
    }
    return HTTPResponse(statusCode: status, headers: headers, body: body)
}

func expectedError(_ item: JSONObject, statusKey: String = "status") throws -> CamlockError? {
    guard let name = item["error"]?.stringValue else {
        return nil
    }
    let code = try #require(ErrorCode(rawValue: name))
    return CamlockError(code, statusCode: integerValue(item[statusKey]), retryAfter: finiteFloat(item["retry_after"]))
}

func expectFailure(
    _ expected: CamlockError, _ label: String, sourceLocation: SourceLocation = #_sourceLocation,
    _ body: () async throws -> some Any,
) async {
    do {
        _ = try await body()
        Issue.record("\(label): expected \(expected.code.rawValue)", sourceLocation: sourceLocation)
    } catch let error as CamlockError {
        #expect(error == expected, "\(label)", sourceLocation: sourceLocation)
        let text = "\(error) \(String(reflecting: error)) \(error.localizedDescription)"
        #expect(!text.contains(syntheticKey) && !text.contains("Synthetic prompt"), sourceLocation: sourceLocation)
    } catch {
        Issue.record("\(label): unexpected \(error)", sourceLocation: sourceLocation)
    }
}

func sentPayload(_ request: HTTPRequest) throws -> JSONValue {
    try JSONCodec.decode(#require(request.body))
}

func jsonEquivalent(_ left: JSONValue, _ right: JSONValue) -> Bool {
    switch (left, right) {
    case let (.number(left), .number(right)):
        left.doubleValue == right.doubleValue
    case let (.array(left), .array(right)):
        left.count == right.count && zip(left, right).allSatisfy(jsonEquivalent)
    case let (.object(left), .object(right)):
        left.count == right.count && left.allSatisfy { entry in
            right[entry.key].map { jsonEquivalent(entry.value, $0) } ?? false
        }
    default:
        left == right
    }
}

func expectedUsage(_ value: JSONValue?) -> Usage? {
    guard case let .object(usage)? = value else {
        return nil
    }
    return Usage(
        promptTokens: integerValue(usage["prompt_tokens"]),
        completionTokens: integerValue(usage["completion_tokens"]),
        reasoningTokens: integerValue(usage["reasoning_tokens"]),
        cost: finiteFloat(usage["cost"]),
    )
}

func chatBody(_ text: String = "Synthetic answer") -> JSONObject {
    [
        "model": .string(servingModel),
        "choices": [["finish_reason": "stop", "message": ["role": "assistant", "content": .string(text)]]],
    ]
}

func chatResponse(_ text: String = "Synthetic answer") throws -> HTTPResponse {
    try HTTPResponse(statusCode: 200, body: jsonData(.object(chatBody(text))))
}

func replacing(_ object: JSONObject, _ key: String, with value: JSONValue) -> JSONObject {
    var entries = object.entries.filter { !exactEqual($0.key, key) }
    entries.append(JSONObject.Entry(key: key, value: value))
    return JSONObject(collecting: entries)
}

final class VirtualClock: Sendable {
    private let base = SuspendingClock().now
    private let reads = OSAllocatedUnfairLock(initialState: 0)

    var elapsed: Duration {
        .milliseconds(reads.withLock { $0 })
    }

    func now() -> SuspendingClock.Instant {
        base + .milliseconds(reads.withLock { value in
            value += 1
            return value
        })
    }
}
