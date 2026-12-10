@testable import Camlock
import Foundation
import os
import Testing

private let batchID = "batch_synthetic01"
private let batchesURL = "https://openrouter.ai/api/v1/batches"
private let batchURL = "\(batchesURL)/\(batchID)"
private let validStructuredText = #"{"labels":[{"name":"draft","confidence":0.5}]}"#
private let batchItems = [
    BatchRequest(id: "first", messages: [Message(role: .user, content: "Synthetic prompt one")]),
    BatchRequest(
        id: "second",
        messages: [
            Message(role: .system, content: "Keep it short."),
            Message(role: .user, content: "Synthetic prompt two"),
        ],
        reasoningEffort: .high,
        maxOutputTokens: 128,
    ),
]
private let regexSchema: JSONObject = ["type": "object", "properties": ["value": ["pattern": "^(a+)+$"]]]
private let adversarialText = #"{"value":""# + String(repeating: "a", count: 40) + #"!"}"#
private let recursiveSchema: JSONObject = [
    "type": "object",
    "$ref": "#/$defs/node",
    "$defs": [
        "node": [
            "type": "object",
            "properties": ["child": ["$ref": "#/$defs/node"]],
            "additionalProperties": false,
        ],
    ],
]

private enum BatchMethod: CaseIterable {
    case status
    case results
    case cancel
    case delete

    var suffix: String {
        switch self {
        case .results: "/results"
        case .cancel: "/cancel"
        case .status, .delete: ""
        }
    }

    var httpMethod: HTTPMethod {
        switch self {
        case .status, .results: .get
        case .cancel: .post
        case .delete: .delete
        }
    }

    func call(
        _ client: Client, _ settings: ConnectionSettings, id: String, timeout: TimeInterval = 10,
    ) async throws {
        switch self {
        case .status: _ = try await client.batchStatus(settings, batchID: id, timeout: timeout)
        case .results: _ = try await client.batchResults(settings, batchID: id, timeout: timeout)
        case .cancel: _ = try await client.cancelBatch(settings, batchID: id, timeout: timeout)
        case .delete: try await client.deleteBatch(settings, batchID: id, timeout: timeout)
        }
    }

    func successBody(id: String) -> JSONObject {
        switch self {
        case .delete: ["id": .string(id), "object": "batch"]
        case .results: ["data": [], "has_more": false, "next_cursor": nil]
        case .status, .cancel: ["id": .string(id), "status": "completed"]
        }
    }
}

private final class CountingClock: Sendable {
    private let calls = OSAllocatedUnfairLock(initialState: 0)

    var count: Int {
        calls.withLock { $0 }
    }

    func now() -> SuspendingClock.Instant {
        calls.withLock { $0 += 1 }
        return SuspendingClock().now
    }
}

private final class TickingClock: Sendable {
    private let base = SuspendingClock().now
    private let ticks = OSAllocatedUnfairLock(initialState: 0)

    func now() -> SuspendingClock.Instant {
        base + .milliseconds(ticks.withLock { value in
            value += 50
            return value
        })
    }
}

private func envClient(
    _ transport: MockTransport, tasks: [ModelTask]? = nil, limits: ValidationLimits = .standard,
) throws -> Client {
    try Client(
        tasks: tasks ?? standardTasks(), keyStore: nil, environment: { $0 == envName ? syntheticKey : nil },
        transport: transport, limits: limits,
    )
}

private func strictClient() throws -> (Client, RecordingStore, MockTransport) {
    let store = RecordingStore(failing: true)
    let transport = MockTransport.rejecting()
    return try (
        Client(tasks: standardTasks(), keyStore: store, environment: [:], transport: transport),
        store,
        transport,
    )
}

private func jsonResponse(_ object: JSONObject, status: Int = 200) throws -> HTTPResponse {
    try HTTPResponse(statusCode: status, body: jsonData(.object(object)))
}

private func expectedJob(_ expected: JSONObject) throws -> BatchJob {
    let counts = expected["counts"]?.objectValue.map { counts in
        BatchCounts(
            total: integerValue(counts["total"]) ?? -1,
            completed: integerValue(counts["completed"]) ?? -1,
            failed: integerValue(counts["failed"]) ?? -1,
        )
    }
    return try BatchJob(
        provider: .openrouter,
        id: #require(expected["id"]?.stringValue),
        status: #require(expected["status"]?.stringValue.flatMap(BatchStatus.init(rawValue:))),
        model: expected["model"]?.stringValue,
        counts: counts,
        createdAt: integerValue(expected["created_at"]),
        expiresAt: integerValue(expected["expires_at"]),
        finalizedAt: integerValue(expected["finalized_at"]),
        usage: expectedUsage(expected["usage"]),
    )
}

private func expectRequest(
    _ transport: MockTransport, method: HTTPMethod, url: String, timeout: TimeInterval, label: String,
    sourceLocation: SourceLocation = #_sourceLocation,
) throws -> HTTPRequest {
    let requests = transport.requests
    try #require(requests.count == 1, "\(label)", sourceLocation: sourceLocation)
    let request = requests[0]
    #expect(request.method == method, "\(label)", sourceLocation: sourceLocation)
    #expect(request.url.absoluteString == url, "\(label)", sourceLocation: sourceLocation)
    #expect(request.headers["Authorization"] == "Bearer \(syntheticKey)", sourceLocation: sourceLocation)
    #expect(request.timeout == timeout, "\(label)", sourceLocation: sourceLocation)
    return request
}

private func firstPayload(_ transport: MockTransport) throws -> JSONObject {
    let request = try #require(transport.requests.first)
    return try #require(sentPayload(request).objectValue)
}

private func resultItem(_ id: String, text: String) -> JSONValue {
    ["custom_id": .string(id), "response": ["status_code": 200, "body": .object(chatBody(text))], "error": nil]
}

private func page(_ items: [JSONValue]) -> JSONObject {
    ["data": .array(items), "has_more": false, "next_cursor": nil]
}

private func textPage(_ texts: [String]) -> JSONObject {
    page(texts.enumerated().map { resultItem("item-\($0.offset)", text: $0.element) })
}

private func structuredSchema() throws -> JSONObject {
    let structured = try #require(fixtureObject(named: "openrouter")["structured"]?.objectValue)
    return try #require(structured["schema"]?.objectValue)
}

private func nested(_ depth: Int) -> String {
    String(repeating: #"{"child":"#, count: depth) + "{}" + String(repeating: "}", count: depth)
}

private func expectRedacted(_ value: some Any, sourceLocation: SourceLocation = #_sourceLocation) {
    let rendered = "\(value) \(String(reflecting: value))"
    #expect(!rendered.contains(syntheticKey) && !rendered.contains("Synthetic prompt"), sourceLocation: sourceLocation)
}

struct OpenRouterBatchFixtureTests {
    @Test func batchSubmitResponses() async throws {
        for item in try openRouterCases("batch_submit_responses") {
            let transport = try MockTransport(response: fixtureResponse(item))
            let client = try envClient(transport)
            let call = { try await client.submitBatch(envSettings, task: "labels", requests: batchItems) }
            if let expected = try expectedError(item) {
                await expectFailure(expected, caseName(item), call)
            } else {
                #expect(try await call() == expectedJob(#require(item["expected"]?.objectValue)), "\(caseName(item))")
            }
            _ = try expectRequest(transport, method: .post, url: batchesURL, timeout: 60, label: caseName(item))
        }
    }

    @Test func submitBatchSendsOrderedKeysWithRequestsLast() async throws {
        let transport = try MockTransport(response: jsonResponse(
            ["id": .string(batchID), "status": "validating"],
            status: 202,
        ))
        let client = try envClient(transport)
        let job = try await client.submitBatch(
            envSettings, task: "labels", requests: batchItems, reasoningEffort: .low, maxOutputTokens: 64, timeout: 3.5,
        )
        #expect(job.status == .pending)
        let request = try expectRequest(transport, method: .post, url: batchesURL, timeout: 3.5, label: "ordered")
        #expect(request.headers["Content-Type"] == "application/json")
        let payload = try #require(try sentPayload(request).objectValue)
        #expect(payload.entries.map(\.key) == ["endpoint", "model", "requests"])
        let body = try #require(request.body)
        #expect(body.starts(with: Data(#"{"endpoint":"/v1/chat/completions","model":"#.utf8)))
        let expected: JSONObject = [
            "endpoint": "/v1/chat/completions",
            "model": .string(pinnedModel),
            "requests": [
                [
                    "custom_id": "first",
                    "body": [
                        "model": .string(pinnedModel),
                        "messages": [["role": "user", "content": "Synthetic prompt one"]],
                        "stream": false,
                        "reasoning": ["effort": "low"],
                        "max_tokens": 64,
                    ],
                ],
                [
                    "custom_id": "second",
                    "body": [
                        "model": .string(pinnedModel),
                        "messages": [
                            ["role": "system", "content": "Keep it short."],
                            ["role": "user", "content": "Synthetic prompt two"],
                        ],
                        "stream": false,
                        "reasoning": ["effort": "high"],
                        "max_tokens": 128,
                    ],
                ],
            ],
        ]
        #expect(jsonEquivalent(.object(payload), .object(expected)), "\(payload)")
        let entry = try #require(payload["requests"]?.arrayValue?.first?.objectValue)
        #expect(entry.entries.map(\.key) == ["custom_id", "body"])
        #expect(entry["body"]?.objectValue?.entries.map(\.key) == [
            "model",
            "messages",
            "stream",
            "reasoning",
            "max_tokens",
        ])
    }

    @Test func submitBatchItemDefaultsApplyOnlyWithoutOverrides() async throws {
        let transport = try MockTransport(response: jsonResponse(["id": .string(batchID), "status": "validating"]))
        let client = try envClient(transport)
        let messages = [Message(role: .user, content: "Synthetic prompt")]
        _ = try await client.submitBatch(
            envSettings, task: "labels",
            requests: [
                BatchRequest(id: "plain", messages: messages),
                BatchRequest(id: "effort-only", messages: messages, reasoningEffort: .max),
                BatchRequest(id: "tokens-only", messages: messages, maxOutputTokens: 7),
            ],
            reasoningEffort: .low, maxOutputTokens: 64,
        )
        let bodies = try #require(firstPayload(transport)["requests"]?.arrayValue)
            .map { try #require($0.objectValue?["body"]?.objectValue) }
        #expect(bodies.map { $0["reasoning"] } == [["effort": "low"], ["effort": "max"], ["effort": "low"]])
        #expect(bodies.map { $0["max_tokens"].flatMap(integerValue) } == [64, 64, 7])
    }

    @Test func submitBatchWithoutOptionsSendsNoOptionalFields() async throws {
        let transport = try MockTransport(response: jsonResponse(["id": .string(batchID), "status": "validating"]))
        let client = try envClient(transport)
        _ = try await client.submitBatch(
            envSettings, task: "labels", requests: [BatchRequest(
                id: "one",
                messages: [Message(role: .user, content: "x")],
            )],
        )
        let payload = try firstPayload(transport)
        let body = try #require(payload["requests"]?.arrayValue?.first?.objectValue?["body"])
        #expect(body == [
            "model": .string(pinnedModel),
            "messages": [["role": "user", "content": "x"]],
            "stream": false,
        ])
    }

    @Test func submitBatchResolvesSizePolicyAndSchemaReachesEveryItem() async throws {
        let transport = try MockTransport(response: jsonResponse(["id": .string(batchID), "status": "validating"]))
        let client = try envClient(transport)
        _ = try await client.submitBatch(envSettings, task: "summary", requests: Array(batchItems.prefix(1)))
        let sized = try firstPayload(transport)
        #expect(sized["model"] == "openai/gpt-5.6-luna")
        #expect(sized["requests"]?.arrayValue?.first?.objectValue?["body"]?
            .objectValue?["model"] == "openai/gpt-5.6-luna")

        let schema = try structuredSchema()
        let schemaTransport = try MockTransport(response: jsonResponse([
            "id": .string(batchID),
            "status": "validating",
        ]))
        _ = try await envClient(schemaTransport).submitBatch(
            envSettings, task: "labels", requests: batchItems, schema: schema,
        )
        let payload = try firstPayload(schemaTransport)
        let entries = try #require(payload["requests"]?.arrayValue)
        #expect(entries.count == 2)
        for entry in entries {
            let body = try #require(entry.objectValue?["body"]?.objectValue)
            #expect(body["response_format"] == [
                "type": "json_schema",
                "json_schema": ["name": "camlock_response", "strict": true, "schema": .object(schema)],
            ])
            #expect(body["provider"] == nil)
        }
    }

    @Test(arguments: [Privacy.standard, .noTraining])
    func submitBatchSendsNoProviderRouting(privacy: Privacy) async throws {
        let transport = try MockTransport(response: jsonResponse(["id": .string(batchID), "status": "validating"]))
        let task = try ModelTask(name: "labels", model: .models([.openrouter: pinnedModel]), privacy: privacy)
        _ = try await envClient(transport, tasks: [task]).submitBatch(
            envSettings, task: "labels", requests: Array(batchItems.prefix(1)), schema: structuredSchema(),
        )
        let payload = try firstPayload(transport)
        #expect(!payload.containsExactKey("provider"))
        let body = try #require(payload["requests"]?.arrayValue?.first?.objectValue?["body"]?.objectValue)
        #expect(!body.containsExactKey("provider"))
        let text = try String(decoding: #require(transport.requests.first?.body), as: UTF8.self)
        #expect(!text.contains("require_parameters") && !text.contains("data_collection") && !text.contains("zdr"))
    }

    @Test func submitBatchRejectsZDRBeforeKeyLookup() async throws {
        let task = try ModelTask(name: "labels", model: .models([.openrouter: pinnedModel]), privacy: .zdr)
        for failing in [false, true] {
            let store = RecordingStore(syntheticKey, failing: failing)
            let client = try Client(
                tasks: [task],
                keyStore: store,
                environment: [:],
                transport: MockTransport.rejecting(),
            )
            await expectFailure(CamlockError(.privacyUnavailable), "zdr failing=\(failing)") {
                try await client.submitBatch(appSettings, task: "labels", requests: Array(batchItems.prefix(1)))
            }
            #expect(store.actions.isEmpty)
        }
    }

    @Test func invalidSubmitArgumentsFailBeforeKeyLookup() async throws {
        let (client, store, transport) = try strictClient()
        let messages = [Message(role: .user, content: "Synthetic prompt")]
        let cases: [(String, ErrorCode, String, [BatchRequest], JSONObject?, Int?, TimeInterval)] = [
            ("blank task", .invalidTask, " ", batchItems, nil, nil, 60),
            ("unknown task", .unknownTask, "unknown", batchItems, nil, nil, 60),
            ("no requests", .invalidRequest, "labels", [], nil, nil, 60),
            ("blank id", .invalidRequest, "labels", [BatchRequest(id: " ", messages: messages)], nil, nil, 60),
            (
                "separator id",
                .invalidRequest,
                "labels",
                [BatchRequest(id: "\u{1C}\u{1F}", messages: messages)],
                nil,
                nil,
                60,
            ),
            (
                "duplicate id", .invalidRequest, "labels",
                [BatchRequest(id: "a", messages: messages), BatchRequest(id: "a", messages: messages)], nil, nil, 60,
            ),
            ("no messages", .invalidRequest, "labels", [BatchRequest(id: "a", messages: [])], nil, nil, 60),
            (
                "item tokens", .invalidRequest, "labels",
                [BatchRequest(id: "a", messages: messages, maxOutputTokens: 0)], nil, nil, 60,
            ),
            ("call tokens", .invalidRequest, "labels", batchItems, nil, 0, 60),
            ("negative tokens", .invalidRequest, "labels", batchItems, nil, -1, 60),
            ("array schema", .invalidSchema, "labels", batchItems, ["type": "array"], nil, 60),
            ("zero timeout", .invalidRequest, "labels", batchItems, nil, nil, 0),
            ("negative timeout", .invalidRequest, "labels", batchItems, nil, nil, -1),
            ("nan timeout", .invalidRequest, "labels", batchItems, nil, nil, .nan),
            ("infinite timeout", .invalidRequest, "labels", batchItems, nil, nil, .infinity),
        ]
        for (label, code, task, requests, schema, tokens, timeout) in cases {
            await expectFailure(CamlockError(code), label) {
                try await client.submitBatch(
                    appSettings, task: task, requests: requests, schema: schema, maxOutputTokens: tokens,
                    timeout: timeout,
                )
            }
        }
        #expect(store.actions.isEmpty && transport.requests.isEmpty)

        let missing = try Client(
            tasks: standardTasks(), keyStore: RecordingStore(), environment: [:], transport: MockTransport.rejecting(),
        )
        await expectFailure(CamlockError(.missingKey), "missing key") {
            try await missing.submitBatch(appSettings, task: "labels", requests: batchItems)
        }
    }

    @Test func submitBatchItemIDsAreByteExact() async throws {
        let transport = try MockTransport(response: jsonResponse(["id": .string(batchID), "status": "validating"]))
        let messages = [Message(role: .user, content: "x")]
        _ = try await envClient(transport).submitBatch(
            envSettings, task: "labels",
            requests: [
                BatchRequest(id: "caf\u{E9}", messages: messages),
                BatchRequest(id: "cafe\u{301}", messages: messages),
            ],
        )
        let ids = try #require(firstPayload(transport)["requests"]?.arrayValue)
            .map { $0.objectValue?["custom_id"]?.stringValue }
        #expect(ids.count == 2)
        #expect(ids[0].map { exactEqual($0, "caf\u{E9}") } == true)
        #expect(ids[1].map { exactEqual($0, "cafe\u{301}") } == true)
    }

    @Test func batchStatusResponses() async throws {
        for item in try openRouterCases("batch_status_responses") {
            let transport = try MockTransport(response: fixtureResponse(item))
            let client = try envClient(transport)
            let call = { try await client.batchStatus(envSettings, batchID: batchID) }
            if let expected = try expectedError(item) {
                await expectFailure(expected, caseName(item), call)
            } else {
                let job = try await call()
                #expect(try job == expectedJob(#require(item["expected"]?.objectValue)), "\(caseName(item))")
                expectRedacted(job)
            }
            let request = try expectRequest(transport, method: .get, url: batchURL, timeout: 10, label: caseName(item))
            #expect(request.body == nil)
        }
    }

    @Test func batchCancelResponses() async throws {
        for item in try openRouterCases("batch_cancel_responses") {
            let transport = try MockTransport(response: fixtureResponse(item))
            let client = try envClient(transport)
            let call = { try await client.cancelBatch(envSettings, batchID: batchID) }
            if let expected = try expectedError(item) {
                await expectFailure(expected, caseName(item), call)
            } else {
                #expect(try await call() == expectedJob(#require(item["expected"]?.objectValue)), "\(caseName(item))")
            }
            let request = try expectRequest(
                transport, method: .post, url: "\(batchURL)/cancel", timeout: 10, label: caseName(item),
            )
            #expect(request.body == nil)
        }
    }

    @Test func batchDeleteResponses() async throws {
        for item in try openRouterCases("batch_delete_responses") {
            let transport = try MockTransport(response: fixtureResponse(item))
            let client = try envClient(transport)
            if let expected = try expectedError(item) {
                await expectFailure(expected, caseName(item)) { try await client.deleteBatch(
                    envSettings,
                    batchID: batchID,
                ) }
            } else {
                try await client.deleteBatch(envSettings, batchID: batchID)
            }
            let request = try expectRequest(
                transport,
                method: .delete,
                url: batchURL,
                timeout: 10,
                label: caseName(item),
            )
            #expect(request.body == nil)
        }
    }

    @Test func deleteRequiresANonblankStringID() async throws {
        for body: JSONObject in [["id": " "], ["id": 7], ["id": nil], [:]] {
            let client = try envClient(MockTransport(response: jsonResponse(body)))
            await expectFailure(CamlockError(.invalidResponse, statusCode: 200), "\(body)") {
                try await client.deleteBatch(envSettings, batchID: batchID)
            }
        }
    }

    @Test func failedEnvelopeNeedsAStringIDAndExactFailedStatus() async throws {
        let error: JSONValue = ["code": 401, "message": "synthetic-sensitive-key"]
        let accepted = try envClient(MockTransport(response: jsonResponse([
            "id": "b",
            "status": "failed",
            "error": error,
        ])))
        #expect(try await accepted.batchStatus(envSettings, batchID: batchID).status == .failed)
        for body: JSONObject in [
            ["id": 7, "status": "failed", "error": error],
            ["id": "b", "status": "FAILED", "error": error],
            ["status": "failed", "error": error],
        ] {
            let client = try envClient(MockTransport(response: jsonResponse(body)))
            await expectFailure(CamlockError(.keyRejected, statusCode: 200), "\(body)") {
                try await client.cancelBatch(envSettings, batchID: batchID)
            }
        }
    }

    @Test func nullErrorMembersAreAbsent() async throws {
        let status = try envClient(MockTransport(response: jsonResponse([
            "id": .string(batchID), "status": "in_progress", "error": nil,
        ])))
        #expect(try await status.batchStatus(envSettings, batchID: batchID).status == .inProgress)
        let completion = try envClient(MockTransport(response: jsonResponse(replacing(chatBody(), "error", with: nil))))
        #expect(try await completion.complete(envSettings, task: "summary", messages: syntheticMessages)
            .text == "Synthetic answer")
    }

    @Test func unsafeBatchIDsFailBeforeKeyLookup() async throws {
        let unsafe = ["", " ", "\u{1C}\u{3000}", "a/b", "../key", ".", "..", "a/\u{301}", "/"]
        #expect(!"a/\u{301}".contains(Character("/")))
        for method in BatchMethod.allCases {
            let (client, store, transport) = try strictClient()
            for id in unsafe {
                await expectFailure(CamlockError(.invalidRequest), "\(method) \(id.debugDescription)") {
                    try await method.call(client, appSettings, id: id)
                }
            }
            #expect(store.actions.isEmpty && transport.requests.isEmpty)
        }
    }

    @Test func batchIDSpecialCharactersArePercentEncoded() async throws {
        let cases = [
            ("a?b", "a%3Fb"), ("c#d", "c%23d"), ("e%2Ff", "e%252Ff"), ("%2e%2e", "%252e%252e"), ("sp ace", "sp%20ace"),
            ("...", "..."), ("caf\u{E9}", "caf%C3%A9"),
        ]
        for method in BatchMethod.allCases {
            for (id, encoded) in cases {
                let transport = try MockTransport(response: jsonResponse(method.successBody(id: id)))
                try await method.call(envClient(transport), envSettings, id: id)
                let request = try expectRequest(
                    transport, method: method.httpMethod, url: "\(batchesURL)/\(encoded)\(method.suffix)", timeout: 10,
                    label: "\(method) \(id)",
                )
                #expect(request.url.query == nil && request.url.fragment == nil)
            }
        }
    }

    @Test func batchMethodsRequireKeyAndValidTimeouts() async throws {
        for method in BatchMethod.allCases {
            let missing = try Client(
                tasks: standardTasks(), keyStore: RecordingStore(), environment: [:],
                transport: MockTransport.rejecting(),
            )
            await expectFailure(CamlockError(.missingKey), "\(method) missing key") {
                try await method.call(missing, appSettings, id: batchID)
            }
            let (client, store, transport) = try strictClient()
            for timeout in [0, -1, TimeInterval.nan, .infinity] {
                await expectFailure(CamlockError(.invalidRequest), "\(method) timeout \(timeout)") {
                    try await method.call(client, appSettings, id: batchID, timeout: timeout)
                }
            }
            #expect(store.actions.isEmpty && transport.requests.isEmpty)
        }
    }

    @Test func batchMethodsUseTheAppKeyAndCustomTimeouts() async throws {
        let store = RecordingStore("synthetic-app-key")
        let transport = MockTransport { request in
            #expect(request.headers["Authorization"] == "Bearer synthetic-app-key")
            if request.method == .delete {
                return try jsonResponse(BatchMethod.delete.successBody(id: batchID))
            }
            if request.url.path.hasSuffix("/results") {
                return try jsonResponse(BatchMethod.results.successBody(id: batchID))
            }
            return try jsonResponse(["id": .string(batchID), "status": "in_progress"])
        }
        let client = try Client(tasks: standardTasks(), keyStore: store, environment: [:], transport: transport)
        _ = try await client.batchStatus(appSettings, batchID: batchID, timeout: 2.5)
        _ = try await client.batchResults(appSettings, batchID: batchID, timeout: 4.5)
        _ = try await client.cancelBatch(appSettings, batchID: batchID, timeout: 1.5)
        try await client.deleteBatch(appSettings, batchID: batchID, timeout: 0.5)
        #expect(transport.requests.map(\.method) == [.get, .get, .post, .delete])
        #expect(transport.requests.map(\.url.absoluteString) == [
            batchURL, "\(batchURL)/results", "\(batchURL)/cancel", batchURL,
        ])
        #expect(transport.requests.map(\.timeout) == [2.5, 4.5, 1.5, 0.5])
        #expect(store.actions == Array(repeating: .get, count: 4))
    }

    @Test func batchResultsResponses() async throws {
        let schema = try structuredSchema()
        let expectedParsed = try #require(fixtureObject(named: "openrouter")["structured"]?.objectValue?["expected"])
        for item in try openRouterCases("batch_results_responses") {
            let label = caseName(item)
            let transport = try MockTransport(response: fixtureResponse(item))
            let client = try envClient(transport)
            if let expected = try expectedError(item) {
                await expectFailure(expected, label) { try await client.batchResults(envSettings, batchID: batchID) }
                _ = try expectRequest(transport, method: .get, url: "\(batchURL)/results", timeout: 60, label: label)
                continue
            }
            let page = try await client.batchResults(
                envSettings, batchID: batchID, schema: schema, cursor: "cursor-synthetic-1", limit: 500, timeout: 3.5,
            )
            _ = try expectRequest(
                transport, method: .get, url: "\(batchURL)/results?cursor=cursor-synthetic-1&limit=500", timeout: 3.5,
                label: label,
            )
            let expected = try #require(item["expected"]?.objectValue)
            #expect(page.provider == .openrouter && page.batchID == batchID, "\(label)")
            #expect(page.hasMore == (expected["has_more"] == true), "\(label)")
            #expect(page.nextCursor == expected["next_cursor"]?.stringValue, "\(label)")
            let outcomes = try #require(expected["results"]?.objectValue)
            #expect(page.results.map(\.id) == outcomes.entries.map(\.key), "\(label)")
            for (result, outcome) in zip(page.results, outcomes.entries) {
                let expectation = try #require(outcome.value.objectValue)
                let code = expectation["error"]?.stringValue.flatMap(ErrorCode.init(rawValue:))
                #expect(result.error == code, "\(label) \(result.id)")
                #expect(result.statusCode == integerValue(expectation["status_code"]), "\(label) \(result.id)")
                if code == nil {
                    let completion = try #require(result.completion, "\(label) \(result.id)")
                    #expect(completion.text == validStructuredText)
                    #expect(completion.model == servingModel)
                    let parsed = try #require(completion.parsed)
                    #expect(jsonEquivalent(.object(parsed), expectedParsed))
                } else {
                    #expect(result.completion == nil, "\(label) \(result.id)")
                }
            }
            expectRedacted(page)
        }
    }

    @Test func mixedPageOkItemCarriesUsage() async throws {
        let item = try #require(try openRouterCases("batch_results_responses").first { caseName($0) == "mixed_page" })
        let client = try envClient(MockTransport(response: fixtureResponse(item)))
        let page = try await client.batchResults(envSettings, batchID: batchID, schema: structuredSchema())
        let completion = try #require(page.results.first?.completion)
        #expect(completion.usage == Usage(promptTokens: 10, completionTokens: 5, reasoningTokens: nil, cost: 0.0001))
    }

    @Test func batchResultsWithoutSchemaKeepsTextUnparsed() async throws {
        let item = try #require(try openRouterCases("batch_results_responses").first { caseName($0) == "final_page" })
        let page = try await envClient(MockTransport(response: fixtureResponse(item)))
            .batchResults(envSettings, batchID: batchID)
        #expect(!page.hasMore && page.nextCursor == nil)
        let result = try #require(page.results.first)
        #expect(page.results.count == 1 && result.id == "ok-2" && result.error == nil)
        #expect(result.completion?.parsed == nil)
        #expect(result.completion?.text == validStructuredText)
    }

    @Test func batchResultsEnforcesTheLimit() async throws {
        let body = textPage(["Synthetic answer", "Synthetic answer"])
        await expectFailure(CamlockError(.invalidResponse, statusCode: 200), "over limit") {
            try await envClient(MockTransport(response: jsonResponse(body))).batchResults(
                envSettings, batchID: batchID, limit: 1,
            )
        }
        let page = try await envClient(MockTransport(response: jsonResponse(body))).batchResults(
            envSettings, batchID: batchID, limit: 2,
        )
        #expect(page.results.count == 2 && page.results.allSatisfy { $0.error == nil })
    }

    @Test func batchResultsEnvelopeEdgeCases() async throws {
        let invalid: [JSONObject] = [
            ["data": [], "has_more": false, "next_cursor": 7],
            ["data": [], "has_more": true],
            ["data": [], "next_cursor": nil],
            ["has_more": false],
            page([resultItem("a", text: "x"), ["custom_id": 7, "response": nil, "error": ["type": "x"]]]),
        ]
        for body in invalid {
            await expectFailure(CamlockError(.invalidResponse, statusCode: 200), "\(body)") {
                try await envClient(MockTransport(response: jsonResponse(body))).batchResults(
                    envSettings,
                    batchID: batchID,
                )
            }
        }
        let distinct = page([resultItem("caf\u{E9}", text: "x"), resultItem("cafe\u{301}", text: "y")])
        let page = try await envClient(MockTransport(response: jsonResponse(distinct)))
            .batchResults(envSettings, batchID: batchID)
        #expect(page.results.count == 2)
        let cursorPage: JSONObject = ["data": [], "has_more": false, "next_cursor": "c2"]
        let last = try await envClient(MockTransport(response: jsonResponse(cursorPage)))
            .batchResults(envSettings, batchID: batchID)
        #expect(!last.hasMore && last.nextCursor == "c2")
    }

    @Test func batchResultsChecksEveryCustomIDBeforeAnyValidation() async throws {
        let clock = CountingClock()
        let limits = ValidationLimits(clock: clock.now)
        let schema: JSONObject = ["type": "object", "properties": ["value": ["pattern": "^[a-z]+$"]]]
        let countAtRequest = OSAllocatedUnfairLock(initialState: -1)
        let lateFailure = page([
            resultItem("valid", text: #"{"value":"word"}"#),
            ["custom_id": " ", "response": nil, "error": nil],
        ])
        let transport = MockTransport { _ in
            countAtRequest.withLock { $0 = clock.count }
            return try jsonResponse(lateFailure)
        }
        await expectFailure(CamlockError(.invalidResponse, statusCode: 200), "late custom_id") {
            try await envClient(transport, limits: limits).batchResults(envSettings, batchID: batchID, schema: schema)
        }
        #expect(countAtRequest.withLock { $0 } == clock.count)

        let healthy = MockTransport { _ in
            countAtRequest.withLock { $0 = clock.count }
            return try jsonResponse(textPage([#"{"value":"word"}"#]))
        }
        let page = try await envClient(healthy, limits: limits).batchResults(
            envSettings, batchID: batchID, schema: schema,
        )
        #expect(page.results.first?.completion?.parsed == ["value": "word"])
        #expect(clock.count > countAtRequest.withLock { $0 })
    }

    @Test func clippedPageBudgetFailsTheWholePage() async throws {
        for texts in [[adversarialText], [adversarialText, adversarialText]] {
            let clock = VirtualClock()
            let client = try envClient(
                MockTransport(response: jsonResponse(textPage(texts))), limits: ValidationLimits(clock: clock.now),
            )
            await expectFailure(CamlockError(.timeout, statusCode: 200), "clipped \(texts.count)") {
                try await client.batchResults(envSettings, batchID: batchID, schema: regexSchema, timeout: 0.2)
            }
            #expect((.milliseconds(200) ... .milliseconds(300)).contains(clock.elapsed), "clipped \(texts.count)")
        }
    }

    @Test func unclippedItemTimeoutIsIsolated() async throws {
        let limits = ValidationLimits(regexTimeout: .milliseconds(50))
        let client = try envClient(
            MockTransport(response: jsonResponse(textPage([adversarialText, #"{"value":"aaa"}"#]))), limits: limits,
        )
        let page = try await client.batchResults(envSettings, batchID: batchID, schema: regexSchema, timeout: 30)
        try #require(page.results.count == 2)
        #expect(page.results[0].error == .timeout && page.results[0].completion == nil)
        #expect(page.results[0].statusCode == 200)
        #expect(page.results[1].error == nil)
        #expect(page.results[1].completion?.parsed == ["value": "aaa"])
    }

    @Test func regexItemsShareOnePageBudget() async throws {
        let schema: JSONObject = ["type": "object", "properties": ["value": ["pattern": "^[a-z]+$"]]]
        let body = try jsonResponse(textPage(Array(repeating: #"{"value":"word"}"#, count: 12)))
        let roomy = try envClient(MockTransport(response: body))
        let page = try await roomy.batchResults(envSettings, batchID: batchID, schema: schema)
        #expect(page.results.count == 12)
        #expect(page.results.allSatisfy { $0.error == nil && $0.completion?.parsed == ["value": "word"] })

        // Virtual clock: each item stays far under regexTimeout, but together they outlast the page timeout.
        let ticking = TickingClock()
        let limits = ValidationLimits(regexTimeout: .seconds(1), clock: ticking.now)
        let unlimited = try await envClient(MockTransport(response: body), limits: limits)
            .batchResults(envSettings, batchID: batchID, schema: schema, timeout: 1_000_000)
        #expect(unlimited.results.allSatisfy { $0.error == nil })
        await expectFailure(CamlockError(.timeout, statusCode: 200), "shared page budget") {
            try await envClient(MockTransport(response: body), limits: ValidationLimits(
                regexTimeout: .seconds(1), clock: TickingClock().now,
            )).batchResults(envSettings, batchID: batchID, schema: schema, timeout: 2)
        }
    }

    @Test func deeplyNestedOutputIsAnIsolatedItemError() async throws {
        var regexRecursive = recursiveSchema
        regexRecursive = replacing(regexRecursive, "$defs", with: [
            "node": [
                "type": "object",
                "properties": ["child": ["$ref": "#/$defs/node"], "name": ["type": "string", "pattern": "^[a-z]+$"]],
                "additionalProperties": false,
            ],
        ])
        for schema in [recursiveSchema, regexRecursive] {
            let body = page([resultItem("deep", text: nested(500)), resultItem("shallow", text: #"{"child":{}}"#)])
            let page = try await envClient(MockTransport(response: jsonResponse(body)))
                .batchResults(envSettings, batchID: batchID, schema: schema)
            try #require(page.results.count == 2)
            #expect(page.results[0].error == .invalidSchema && page.results[0].completion == nil)
            #expect(page.results[1].error == nil && page.results[1].completion != nil)
        }
    }

    @Test func validationUnavailableAndExhaustedBudgetFailThePage() async throws {
        #expect(OpenRouter.failsPage(CamlockError(.validationUnavailable, statusCode: 200), validator: nil))
        #expect(!OpenRouter.failsPage(CamlockError(.timeout, statusCode: 200), validator: nil))
        #expect(!OpenRouter.failsPage(CamlockError(.invalidSchema, statusCode: 200), validator: nil))
        let prepared = try await prepareSchema(regexSchema)
        let spent = BatchSchemaValidator(schema: prepared, pageTimeout: 0)
        let fresh = BatchSchemaValidator(schema: prepared, pageTimeout: 30)
        #expect(OpenRouter.failsPage(CamlockError(.timeout, statusCode: 200), validator: spent))
        #expect(!OpenRouter.failsPage(CamlockError(.timeout, statusCode: 200), validator: fresh))
        #expect(!OpenRouter.failsPage(CamlockError(.invalidStructuredOutput, statusCode: 200), validator: spent))
    }

    @Test func batchItemErrorTypeTable() async throws {
        let table: [(String, ErrorCode)] = [
            ("authentication", .keyRejected), ("permission_denied", .forbidden), ("payment_required", .creditsRequired),
            ("rate_limit_exceeded", .rateLimited), ("timeout", .timeout), ("invalid_request", .invalidRequest),
            ("content_policy_violation", .contentFiltered), ("refusal", .contentFiltered),
            ("context_length_exceeded", .invalidRequest), ("max_tokens_exceeded", .invalidRequest),
            ("token_limit_exceeded", .invalidRequest), ("string_too_long", .invalidRequest),
            ("invalid_prompt", .invalidRequest), ("payload_too_large", .invalidRequest),
            ("unprocessable", .invalidRequest), ("invalid_image", .invalidRequest),
            ("image_too_large", .invalidRequest), ("image_too_small", .invalidRequest),
            ("unsupported_image_format", .invalidRequest), ("image_not_found", .invalidRequest),
            ("image_download_failed", .invalidRequest), ("precondition_failed", .invalidRequest),
            ("not_found", .invalidRequest), ("Authentication", .providerError),
        ]
        #expect(batchItemErrors.count == table.count - 1)
        let items: [JSONValue] = table.enumerated().map { index, entry in
            [
                "custom_id": .string("item-\(index)"), "response": nil,
                "error": [
                    "type": "api_error",
                    "message": .string(syntheticKey),
                    "param": nil,
                    "error_type": .string(entry.0),
                ],
            ]
        }
        let page = try await envClient(MockTransport(response: jsonResponse(page(items))))
            .batchResults(envSettings, batchID: batchID)
        #expect(page.results.map(\.error) == table.map(\.1))
        #expect(page.results.allSatisfy { $0.completion == nil && $0.statusCode == nil })
    }

    @Test func cursorAndLimitAreQueryEncoded() async throws {
        let transport = try MockTransport(response: jsonResponse(BatchMethod.results.successBody(id: batchID)))
        _ = try await envClient(transport).batchResults(envSettings, batchID: batchID, cursor: "a+b c/=&é", limit: 1000)
        _ = try expectRequest(
            transport, method: .get, url: "\(batchURL)/results?cursor=a%2Bb+c%2F%3D%26%C3%A9&limit=1000", timeout: 60,
            label: "cursor",
        )
    }

    @Test func invalidBatchResultsArgumentsFailBeforeKeyLookup() async throws {
        let (client, store, transport) = try strictClient()
        let cases: [(String, ErrorCode, String?, Int?, JSONObject?, TimeInterval)] = [
            ("blank cursor", .invalidRequest, " ", nil, nil, 60),
            ("empty cursor", .invalidRequest, "", nil, nil, 60),
            ("zero limit", .invalidRequest, nil, 0, nil, 60),
            ("large limit", .invalidRequest, nil, 1001, nil, 60),
            ("negative limit", .invalidRequest, nil, -1, nil, 60),
            ("zero timeout", .invalidRequest, nil, nil, nil, 0),
            ("array schema", .invalidSchema, nil, nil, ["type": "array"], 60),
        ]
        for (label, code, cursor, limit, schema, timeout) in cases {
            await expectFailure(CamlockError(code), label) {
                try await client.batchResults(
                    appSettings, batchID: batchID, schema: schema, cursor: cursor, limit: limit, timeout: timeout,
                )
            }
        }
        await expectFailure(CamlockError(.invalidRequest), "bad id before schema") {
            try await client.batchResults(appSettings, batchID: "a/b", schema: ["type": "array"])
        }
        #expect(store.actions.isEmpty && transport.requests.isEmpty)
    }

    @Test func itemResponseEdgeCases() async throws {
        let items: [JSONValue] = [
            ["custom_id": "float-status", "response": ["status_code": 200.0, "body": .object(chatBody())]],
            ["custom_id": "out-of-range", "response": ["status_code": 99, "body": .object(chatBody())]],
            ["custom_id": "non-dict-response", "response": "x"],
            ["custom_id": "error-without-body", "response": ["status_code": 503]],
            ["custom_id": "error-body-not-dict", "response": ["status_code": 401, "body": "x"]],
            ["custom_id": "metadata-type", "response": ["status_code": 400, "body": [
                "error": ["code": 400, "metadata": ["error_type": "rate_limit_exceeded"]],
            ]]],
            ["custom_id": "ok", "response": ["status_code": 201, "body": .object(chatBody())]],
        ]
        let page = try await envClient(MockTransport(response: jsonResponse(page(items))))
            .batchResults(envSettings, batchID: batchID)
        #expect(page.results.map(\.error) == [
            .invalidResponse, .invalidResponse, .invalidResponse, .providerError, .keyRejected, .rateLimited, nil,
        ])
        #expect(page.results.map(\.statusCode) == [nil, nil, nil, 503, 401, 400, 201])
        #expect(page.results.last?.completion?.text == "Synthetic answer")
    }
}
