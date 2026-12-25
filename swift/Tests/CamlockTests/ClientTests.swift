@testable import Camlock
import Foundation
import os
import Testing

private let acceptedKey = HTTPResponse(statusCode: 200, body: Data(#"{"data":{"is_management_key":false}}"#.utf8))
private let posix = Locale(identifier: "en_US_POSIX")

private struct Verdict: Decodable, Equatable {
    let label: String
    let score: Int
}

private struct ThrowingTransport: HTTPTransport {
    let error: any Error

    func send(_: HTTPRequest) async throws -> HTTPResponse {
        throw error
    }
}

private final class BlockingStore: KeyStore, Sendable {
    private let gate = DispatchSemaphore(value: 0)
    private let entered = OSAllocatedUnfairLock(initialState: 0)

    var waiting: Int {
        entered.withLock { $0 }
    }

    func release(_ count: Int) {
        for _ in 0 ..< count {
            gate.signal()
        }
    }

    func getKey(for _: Provider) throws -> String? {
        entered.withLock { $0 += 1 }
        gate.wait()
        return syntheticKey
    }

    func setKey(_: String, for _: Provider) throws {}
}

private func failing(_ code: ErrorCode, statusCode: Int? = nil, _: String = "") -> CamlockError {
    CamlockError(code, statusCode: statusCode)
}

private typealias ArgumentCase = (ErrorCode, String, () async throws -> Any)

private func completionArgumentCases(_ client: Client) -> [ArgumentCase] {
    [
        (
            .invalidTask,
            "blank task",
            { try await client.complete(appSettings, task: " ", messages: syntheticMessages) },
        ),
        (
            .unknownTask,
            "unknown",
            { try await client.complete(appSettings, task: "nope", messages: syntheticMessages) },
        ),
        (.invalidRequest, "no messages", { try await client.complete(appSettings, task: "summary", messages: []) }),
        (.invalidRequest, "zero timeout", {
            try await client.complete(appSettings, task: "summary", messages: syntheticMessages, timeout: 0)
        }),
        (.invalidRequest, "infinite timeout", {
            try await client.complete(appSettings, task: "summary", messages: syntheticMessages, timeout: .infinity)
        }),
        (.invalidRequest, "nan timeout", {
            try await client.complete(appSettings, task: "summary", messages: syntheticMessages, timeout: .nan)
        }),
        (.invalidRequest, "zero tokens", {
            try await client.complete(appSettings, task: "summary", messages: syntheticMessages, maxOutputTokens: 0)
        }),
        (.invalidSchema, "bad schema", {
            try await client.complete(
                appSettings,
                task: "summary",
                messages: syntheticMessages,
                schema: ["type": "array"],
            )
        }),
    ]
}

private func decisionArgumentCases(_ client: Client) -> [ArgumentCase] {
    let options = [ChoiceOption(name: "a", description: "A"), ChoiceOption(name: "b", description: "B")]
    return [
        (
            .invalidRequest,
            "no questions",
            { try await client.decide(appSettings, task: "labels", state: "", questions: [:]) },
        ),
        (.invalidRequest, "bad question key", {
            try await client.decide(appSettings, task: "labels", state: "", questions: ["seen\n": "Seen?"])
        }),
        (.invalidRequest, "long question key", {
            try await client.decide(
                appSettings,
                task: "labels",
                state: "",
                questions: [String(repeating: "a", count: 65): "Q"],
            )
        }),
        (.invalidRequest, "blank question", {
            try await client.decide(appSettings, task: "labels", state: "", questions: ["seen": " "])
        }),
        (.invalidRequest, "blank instructions", {
            try await client.choose(appSettings, task: "labels", state: "", instructions: " ", options: options)
        }),
        (.invalidRequest, "one option", {
            try await client.choose(
                appSettings,
                task: "labels",
                state: "",
                instructions: "Pick",
                options: [options[0]],
            )
        }),
        (.invalidRequest, "duplicate options", {
            try await client.choose(
                appSettings,
                task: "labels",
                state: "",
                instructions: "Pick",
                options: [options[0], options[0]],
            )
        }),
        (.invalidRequest, "blank option", {
            try await client.choose(
                appSettings, task: "labels", state: "", instructions: "Pick",
                options: [ChoiceOption(name: " ", description: "A"), options[1]],
            )
        }),
        (.invalidRequest, "blank description", {
            try await client.choose(
                appSettings, task: "labels", state: "", instructions: "Pick",
                options: [ChoiceOption(name: "a", description: "\u{1F}"), options[1]],
            )
        }),
    ]
}

private func retrievalArgumentCases(_ client: Client) -> [ArgumentCase] {
    [
        (.invalidRequest, "no texts", { try await client.embed(appSettings, task: "labels", texts: []) }),
        (.invalidRequest, "empty text", { try await client.embed(appSettings, task: "labels", texts: ["a", ""]) }),
        (.invalidRequest, "zero dimensions", {
            try await client.embed(appSettings, task: "labels", texts: ["a"], dimensions: 0)
        }),
        (.invalidRequest, "huge dimensions", {
            try await client.embed(appSettings, task: "labels", texts: ["a"], dimensions: 65537)
        }),
        (.invalidRequest, "blank input type", {
            try await client.embed(appSettings, task: "labels", texts: ["a"], inputType: " ")
        }),
        (
            .invalidRequest,
            "blank query",
            { try await client.rerank(appSettings, task: "labels", query: " ", documents: ["d"]) },
        ),
        (
            .invalidRequest,
            "no documents",
            { try await client.rerank(appSettings, task: "labels", query: "q", documents: []) },
        ),
        (.invalidRequest, "zero top n", {
            try await client.rerank(appSettings, task: "labels", query: "q", documents: ["d"], topN: 0)
        }),
    ]
}

struct ClientTests {
    @Test func environmentLookupIsLive() async throws {
        let value = OSAllocatedUnfairLock<String?>(initialState: nil)
        let transport = MockTransport(response: acceptedKey)
        let client = try Client(
            environment: { name in value.withLock { name == envName ? $0 : nil } },
            transport: transport,
        )
        #expect(try client.status(for: envSettings) == ConnectionStatus(settings: envSettings, keyAvailable: false))
        value.withLock { $0 = "  " }
        #expect(try client.status(for: envSettings).keyAvailable == false)
        value.withLock { $0 = syntheticKey }
        #expect(try client.status(for: envSettings).keyAvailable)
        try await client.testConnection(envSettings)
        #expect(transport.requests.first?.headers["Authorization"] == "Bearer \(syntheticKey)")
    }

    @Test func statusWithoutSettingsAndStores() throws {
        let client = try Client(environment: [:], transport: MockTransport.rejecting())
        #expect(try client.status(for: nil) == ConnectionStatus(settings: nil, keyAvailable: false))
        #expect(!client.canSaveKeys)
        #expect(throws: CamlockError(.storeUnavailable)) { try client.status(for: appSettings) }
        let broken = try Client(
            keyStore: RecordingStore(failing: true),
            environment: [:],
            transport: MockTransport.rejecting(),
        )
        #expect(broken.canSaveKeys)
        #expect(throws: CamlockError(.storeUnavailable)) { try broken.status(for: appSettings) }
        let stored = try Client(
            keyStore: RecordingStore(syntheticKey),
            environment: [:],
            transport: MockTransport.rejecting(),
        )
        #expect(try stored.status(for: appSettings).keyAvailable)
    }

    @Test(.timeLimit(.minutes(1))) func blockingKeyStoreLeavesTheCooperativePoolFree() async throws {
        let store = BlockingStore()
        let client = try Client(keyStore: store, transport: MockTransport(response: acceptedKey))
        let callers = 2 * ProcessInfo.processInfo.activeProcessorCount + 2
        let fallback = DispatchWorkItem { store.release(callers) }
        DispatchQueue.global().asyncAfter(deadline: .now() + 15, execute: fallback)
        let started = ContinuousClock.now
        try await withThrowingTaskGroup(of: Void.self) { group in
            for _ in 0 ..< callers {
                group.addTask { try await client.testConnection(appSettings) }
            }
            try await waitUntil { store.waiting == callers }
            #expect(store.waiting == callers)
            #expect(ContinuousClock.now - started < .seconds(10))
            fallback.cancel()
            store.release(callers)
            try await group.waitForAll()
        }
    }

    @Test func duplicateTaskNamesAreRejected() throws {
        let task = try ModelTask(name: "summary", model: .level(.small))
        #expect(throws: CamlockError(.invalidTask)) {
            try Client(tasks: [task, task], environment: [:], transport: MockTransport.rejecting())
        }
        let composed = try ModelTask(name: "caf\u{E9}", model: .level(.small))
        let decomposed = try ModelTask(name: "cafe\u{301}", model: .level(.small))
        _ = try Client(tasks: [composed, decomposed], environment: [:], transport: MockTransport.rejecting())
    }

    @Test func configureVerifiesBeforeWriting() async throws {
        let store = RecordingStore()
        let transport = MockTransport { request in
            #expect(store.actions.isEmpty)
            #expect(request.headers["Authorization"] == "Bearer candidate-key")
            return acceptedKey
        }
        let client = try Client(keyStore: store, environment: [:], transport: transport)
        #expect(try await client.configure(appSettings, apiKey: "candidate-key") == appSettings)
        #expect(store.actions == [.set("candidate-key")])

        let rejected = RecordingStore()
        let rejecting = try Client(
            keyStore: rejected, environment: [:],
            transport: MockTransport(response: HTTPResponse(statusCode: 401, body: Data("{}".utf8))),
        )
        await expectFailure(failing(.keyRejected, statusCode: 401), "rejected") {
            try await rejecting.configure(appSettings, apiKey: "candidate-key")
        }
        #expect(rejected.actions.isEmpty)

        let broken = try Client(
            keyStore: RecordingStore(failing: true), environment: [:], transport: MockTransport(response: acceptedKey),
        )
        await expectFailure(failing(.storeUnavailable), "broken store") {
            try await broken.configure(appSettings, apiKey: "candidate-key")
        }
        let storeless = try Client(environment: [:], transport: MockTransport.rejecting())
        await expectFailure(failing(.storeUnavailable), "no store") {
            try await storeless.configure(appSettings, apiKey: "candidate-key")
        }
        await expectFailure(failing(.missingKey), "no key") {
            try await client.configure(appSettings)
        }
    }

    @Test func configureEnvironmentTestsTheSelectedKey() async throws {
        let transport = MockTransport(response: acceptedKey)
        let store = RecordingStore()
        let client = try Client(keyStore: store, environment: [envName: syntheticKey], transport: transport)
        #expect(try await client.configure(envSettings) == envSettings)
        #expect(transport.requests.count == 1)
        #expect(store.actions.isEmpty)
        await expectFailure(failing(.invalidRequest), "env with api key") {
            try await client.configure(envSettings, apiKey: "candidate-key")
        }
    }

    @Test func testConnectionRejectsAnExplicitKeyForEnvironment() async throws {
        let client = try Client(environment: [envName: syntheticKey], transport: MockTransport.rejecting())
        await expectFailure(failing(.invalidRequest), "env") {
            try await client.testConnection(envSettings, apiKey: "candidate-key")
        }
        let transport = MockTransport(response: acceptedKey)
        let store = RecordingStore()
        let app = try Client(keyStore: store, environment: [:], transport: transport)
        try await app.testConnection(appSettings, apiKey: "candidate-key")
        #expect(store.actions.isEmpty)
        #expect(transport.requests.first?.headers["Authorization"] == "Bearer candidate-key")
    }

    @Test(arguments: [
        (nil, ErrorCode.missingKey), ("", .missingKey), (" \t\u{3000}", .missingKey),
        ("key with space", .malformedKey), ("k\u{E9}y", .malformedKey), ("key\u{7F}", .malformedKey),
        ("key\tvalue", .malformedKey), (" padded", .malformedKey),
    ] as [(String?, ErrorCode)])
    func keysAreValidatedBeforeTransport(key: String?, code: ErrorCode) async throws {
        let environment = key.map { [envName: $0] } ?? [:]
        let client = try Client(tasks: standardTasks(), environment: environment, transport: MockTransport.rejecting())
        await expectFailure(failing(code), "test") { try await client.testConnection(envSettings) }
        await expectFailure(failing(code), "status") { try await client.keyStatus(envSettings) }
        await expectFailure(failing(code), "complete") {
            try await client.complete(envSettings, task: "summary", messages: syntheticMessages)
        }
    }

    @Test func sizeTasksAreRejectedBeforeKeyLookup() async throws {
        let store = RecordingStore(failing: true)
        let client = try Client(
            tasks: standardTasks(),
            keyStore: store,
            environment: [:],
            transport: MockTransport.rejecting(),
        )
        let options = [ChoiceOption(name: "a", description: "A"), ChoiceOption(name: "b", description: "B")]
        await expectFailure(failing(.invalidTask), "decide") {
            try await client.decide(appSettings, task: "summary", state: "s", questions: ["seen": "Seen?"])
        }
        await expectFailure(failing(.invalidTask), "choose") {
            try await client.choose(appSettings, task: "summary", state: "s", instructions: "Pick", options: options)
        }
        await expectFailure(failing(.invalidTask), "embed") {
            try await client.embed(appSettings, task: "summary", texts: ["text"])
        }
        await expectFailure(failing(.invalidTask), "rerank") {
            try await client.rerank(appSettings, task: "summary", query: "q", documents: ["d"])
        }
        #expect(store.actions.isEmpty)
    }

    @Test func invalidArgumentsFailBeforeKeyLookup() async throws {
        let store = RecordingStore(failing: true)
        let client = try Client(
            tasks: standardTasks(),
            keyStore: store,
            environment: [:],
            transport: MockTransport.rejecting(),
        )
        let cases = completionArgumentCases(client) + decisionArgumentCases(client) + retrievalArgumentCases(client)
        for (code, label, call) in cases {
            await expectFailure(failing(code), label) { try await call() }
        }
        #expect(store.actions.isEmpty)
    }

    @Test func catalogArgumentsAreCheckedBeforeRequests() async throws {
        let tasks = try [
            ModelTask(name: "empty", model: .models([.openrouter: "example//model"])),
            ModelTask(name: "dot", model: .models([.openrouter: "example/./model"])),
            ModelTask(name: "dots", model: .models([.openrouter: "../model"])),
            ModelTask(name: "trailing", model: .models([.openrouter: "example/model/"])),
            ModelTask(name: "long", model: .models([.openrouter: String(repeating: "m", count: 70000)])),
        ]
        let client = try Client(tasks: tasks, environment: [:], transport: MockTransport.rejecting())
        for name in ["empty", "dot", "dots", "trailing"] {
            await expectFailure(failing(.invalidTask), name) { try await client.modelInfo(
                provider: .openrouter,
                task: name,
            ) }
        }
        await expectFailure(failing(.invalidRequest), "long") { try await client.modelInfo(
            provider: .openrouter,
            task: "long",
        ) }
        await expectFailure(failing(.unknownTask), "unknown") { try await client.modelInfo(
            provider: .openrouter,
            task: "x",
        ) }
        await expectFailure(failing(.invalidRequest), "timeout") {
            try await client.modelInfo(provider: .openrouter, task: "empty", timeout: -1)
        }
        await expectFailure(failing(.invalidRequest), "no training") {
            try await client.listModels(provider: .openrouter, kind: .completion, privacy: .noTraining)
        }
        await expectFailure(failing(.invalidRequest), "list timeout") {
            try await client.listModels(provider: .openrouter, kind: .completion, timeout: 0)
        }
    }

    @Test func catalogCallsSendNoCredentials() async throws {
        let entry = #"{"id":"openai/gpt-5.6-luna","endpoints":["/api/v1/chat/completions"]}"#
        let transport = MockTransport { request in
            #expect(request.headers["Authorization"] == nil)
            switch request.url.path {
            case "/api/v1/endpoints/zdr": return HTTPResponse(statusCode: 200, body: Data(#"{"data":[]}"#.utf8))
            case "/api/v1/models": return HTTPResponse(statusCode: 200, body: Data("{\"data\":[\(entry)]}".utf8))
            default: return HTTPResponse(statusCode: 200, body: Data("{\"data\":\(entry)}".utf8))
            }
        }
        let store = RecordingStore(failing: true)
        let client = try Client(
            tasks: [ModelTask(name: "summary", model: .level(.small))], keyStore: store,
            environment: [envName: syntheticKey], transport: transport,
        )
        let info = try await client.modelInfo(provider: .openrouter, task: "summary", timeout: 2.5)
        let models = try await client.listModels(provider: .openrouter, kind: .completion, timeout: 4)
        #expect(info.model == "openai/gpt-5.6-luna")
        #expect(models == [info])
        #expect(transport.requests.map(\.url.absoluteString) == [
            "https://openrouter.ai/api/v1/model/openai/gpt-5.6-luna",
            "https://openrouter.ai/api/v1/endpoints/zdr",
            "https://openrouter.ai/api/v1/models?output_modalities=text",
            "https://openrouter.ai/api/v1/endpoints/zdr",
        ])
        #expect(transport.requests.map(\.timeout) == [2.5, 2.5, 4, 4])
        #expect(store.actions.isEmpty)
    }

    @Test func modelPathIsPercentEncoded() async throws {
        let transport = MockTransport { _ in HTTPResponse(statusCode: 404) }
        let task = try ModelTask(name: "odd", model: .models([.openrouter: "vendor/m o+d~el:free"]))
        let client = try Client(tasks: [task], environment: [:], transport: transport)
        await expectFailure(failing(.invalidTask, statusCode: 404), "404") {
            try await client.modelInfo(provider: .openrouter, task: "odd")
        }
        #expect(transport.requests.map(\.url.absoluteString) == [
            "https://openrouter.ai/api/v1/model/vendor/m%20o%2Bd~el:free",
        ])
    }

    @Test(arguments: [
        ("0.0000002", "0.0000002"), ("2e-7", "0.0000002"), ("1E30", "1000000000000000000000000000000"),
        ("12.5e-1", "1.25"), ("0.00", "0"), ("000123.4500", "123.45"),
        ("0.000000000000000000000000000001", "0.000000000000000000000000000001"),
        ("12345678901234567890123456789012345678e-20", "123456789012345678.90123456789012345678"),
        ("123456789012345678901234567890123456789e-20", "1234567890123456789.0123456789012345679"),
    ])
    func pricesAreExactDecimals(text: String, expected: String) {
        #expect(price(.string(text)) == Decimal(string: expected, locale: posix))
    }

    @Test(arguments: [
        "1e31", "1e-31", "0e31", "0e-31", "0.0000000000000000000000000000001", "1e99999999999999999999999",
        "123456789012345678901234567890123", "-1", "+1", " 1",
        "1 ", "1.", ".5", "1e", "1e+", "0x10", "NaN", "Infinity", "\u{0661}", "1_0", "",
    ])
    func malformedPricesAreAbsent(text: String) {
        #expect(price(.string(text)) == nil)
    }

    @Test func numericPricesAreAbsent() {
        #expect(price(0.5) == nil)
        #expect(price(nil) == nil)
        #expect(price(.null) == nil)
    }

    @Test func completionDecodesIntoATypedStruct() async throws {
        let schema: JSONObject = [
            "type": "object",
            "properties": ["label": ["type": "string"], "score": ["type": "integer"]],
            "required": ["label", "score"],
            "additionalProperties": false,
        ]
        let transport = try MockTransport(response: chatResponse(#"{"label":"draft","score":3}"#))
        let client = try Client(tasks: standardTasks(), environment: [envName: syntheticKey], transport: transport)
        let completion = try await client.complete(
            envSettings,
            task: "labels",
            messages: syntheticMessages,
            schema: schema,
        )
        #expect(try completion.decode(Verdict.self) == Verdict(label: "draft", score: 3))
        #expect(throws: CamlockError(.invalidStructuredOutput)) { try completion.decode([Int].self) }
    }

    @Test func privacyRoutingReachesEveryRequest() async throws {
        let bodies = OSAllocatedUnfairLock<[JSONValue?]>(initialState: [])
        let transport = MockTransport { request in
            let payload = try sentPayload(request).objectValue
            bodies.withLock { $0.append(payload?["provider"]) }
            return try chatResponse("{}")
        }
        let tasks = try [
            ModelTask(name: "zdr", model: .models([.openrouter: pinnedModel]), privacy: .zdr),
            ModelTask(name: "deny", model: .level(.small), privacy: .noTraining),
            ModelTask(name: "plain", model: .level(.small)),
        ]
        let client = try Client(tasks: tasks, environment: [envName: syntheticKey], transport: transport)
        let schema: JSONObject = ["type": "object"]
        _ = try await client.complete(envSettings, task: "zdr", messages: syntheticMessages, schema: schema)
        _ = try await client.complete(envSettings, task: "zdr", messages: syntheticMessages)
        _ = try await client.complete(envSettings, task: "deny", messages: syntheticMessages)
        _ = try await client.complete(envSettings, task: "plain", messages: syntheticMessages)
        let expected: [JSONValue?] = [
            ["require_parameters": true, "zdr": true],
            ["zdr": true],
            ["data_collection": "deny"],
            nil,
        ]
        #expect(bodies.withLock { $0 } == expected)
    }

    @Test func privacyRoutingReachesEveryMethod() async throws {
        let providers = OSAllocatedUnfairLock<[JSONValue?]>(initialState: [])
        let policyBody = """
        {"error":{"code":404,"message":"x","metadata":{"failed_routing_step":"Filter by Data Policy"}}}
        """
        let transport = MockTransport { request in
            providers.withLock { $0.append(try? sentPayload(request).objectValue?["provider"]) }
            return HTTPResponse(statusCode: 404, body: Data(policyBody.utf8))
        }
        let tasks = try [
            ModelTask(name: "zdr", model: .models([.openrouter: pinnedModel]), privacy: .zdr),
            ModelTask(name: "deny", model: .models([.openrouter: pinnedModel]), privacy: .noTraining),
            ModelTask(name: "plain", model: .models([.openrouter: pinnedModel])),
        ]
        let client = try Client(tasks: tasks, environment: [envName: syntheticKey], transport: transport)
        let options = [ChoiceOption(name: "a", description: "A"), ChoiceOption(name: "b", description: "B")]
        let expected: [String: JSONValue?] = ["zdr": ["zdr": true], "deny": ["data_collection": "deny"], "plain": nil]
        for (name, provider) in expected.sorted(by: { $0.key < $1.key }) {
            let calls: [() async throws -> Void] = [
                { _ = try await client.decide(envSettings, task: name, state: "", questions: ["q": "Q?"]) },
                {
                    _ = try await client.choose(
                        envSettings, task: name, state: "", instructions: "i", options: options,
                    )
                },
                { _ = try await client.embed(envSettings, task: name, texts: ["t"]) },
                { _ = try await client.rerank(envSettings, task: name, query: "q", documents: ["d"]) },
            ]
            for call in calls {
                providers.withLock { $0 = [] }
                await expectFailure(failing(.privacyUnavailable, statusCode: 404), name, call)
                #expect(providers.withLock { $0 } == [provider], "\(name)")
            }
        }
    }

    @Test func customTransportsCannotBypassBodyChecks() async throws {
        let body = Data(#"{"data":{"is_management_key":false}}"#.utf8)
        let responses = [
            HTTPResponse(statusCode: 200, body: body, bodyRejected: true),
            HTTPResponse(statusCode: 200, headers: ["content-encoding": "identity, gzip"], body: body),
            HTTPResponse(statusCode: 200, body: Data(count: maxResponseBodyBytes + 1)),
        ]
        for response in responses {
            let client = try Client(environment: [envName: syntheticKey], transport: MockTransport(response: response))
            await expectFailure(failing(.invalidResponse, statusCode: 200), "body") {
                try await client.testConnection(envSettings)
            }
        }
        let identity = try Client(
            environment: [envName: syntheticKey],
            transport: MockTransport(response: HTTPResponse(
                statusCode: 200,
                headers: ["Content-Encoding": " Identity "],
                body: body,
            )),
        )
        try await identity.testConnection(envSettings)
        let rejected = try Client(
            environment: [envName: syntheticKey],
            transport: MockTransport(response: HTTPResponse(
                statusCode: 429, headers: ["Content-Encoding": "gzip", "retry-after": "3"], body: body,
                bodyRejected: true,
            )),
        )
        await expectFailure(CamlockError(.rateLimited, statusCode: 429, retryAfter: 3), "rejected error") {
            try await rejected.testConnection(envSettings)
        }
    }

    @Test func transportFailuresMapToStableCodes() async throws {
        let cases: [(any Error, CamlockError)] = [
            (URLError(.timedOut), CamlockError(.timeout)),
            (URLError(.notConnectedToInternet), CamlockError(.networkError)),
            (CocoaError(.fileReadUnknown), CamlockError(.networkError)),
            (CamlockError(.timeout, retryAfter: 3), CamlockError(.timeout)),
            (CamlockError(.timeout, statusCode: 500), CamlockError(.providerError, statusCode: 500)),
            (
                CamlockError(.timeout, statusCode: 429, retryAfter: 3),
                CamlockError(.rateLimited, statusCode: 429, retryAfter: 3),
            ),
            (CamlockError(.networkError, statusCode: 402), CamlockError(.creditsRequired, statusCode: 402)),
            (CamlockError(.timeout, statusCode: 200, retryAfter: 3), CamlockError(.timeout, statusCode: 200)),
            (CamlockError(.networkError, statusCode: 204), CamlockError(.networkError, statusCode: 204)),
        ]
        for (error, expected) in cases {
            let client = try Client(environment: [envName: syntheticKey], transport: ThrowingTransport(error: error))
            await expectFailure(expected, "\(expected)") { try await client.testConnection(envSettings) }
        }
        let anonymous = try Client(transport: ThrowingTransport(error: CamlockError(.timeout, statusCode: 401)))
        await expectFailure(CamlockError(.providerError, statusCode: 401), "anonymous") {
            try await anonymous.listModels(provider: .openrouter, kind: .completion)
        }
        let cancelled = try Client(
            environment: [envName: syntheticKey],
            transport: ThrowingTransport(error: CancellationError()),
        )
        await #expect(throws: CancellationError.self) { try await cancelled.testConnection(envSettings) }
        let cancelledTask = Task {
            let client = try Client(
                environment: [envName: syntheticKey],
                transport: ThrowingTransport(error: URLError(.cancelled)),
            )
            while !Task.isCancelled {
                await Task.yield()
            }
            try await client.testConnection(envSettings)
        }
        cancelledTask.cancel()
        await #expect(throws: CancellationError.self) { try await cancelledTask.value }
    }

    @Test func retryAfterIgnoresSuccessfulStatuses() async throws {
        let body = replacing(chatBody(), "error", with: ["code": 429, "message": .string(syntheticKey)])
        let response = try HTTPResponse(statusCode: 200, headers: ["Retry-After": "7"], body: jsonData(.object(body)))
        let client = try Client(
            tasks: standardTasks(),
            environment: [envName: syntheticKey],
            transport: MockTransport(response: response),
        )
        await expectFailure(failing(.rateLimited, statusCode: 200), "retry") {
            try await client.complete(envSettings, task: "summary", messages: syntheticMessages)
        }
    }

    @Test(arguments: [
        ("AAAAPx==", [0, 0, 0, 0x3F] as [UInt8]?), ("AAAAPwA=", [0, 0, 0, 0x3F, 0]), ("AAA=", [0, 0]), ("", []),
        ("AAAAPw", nil), ("AAAAP===", nil), ("AA==AA==", nil), ("====", nil), ("AA A", nil), ("AA\nA", nil),
        ("AA-_", nil), ("\u{E9}\u{E9}", nil),
    ])
    func base64DecodingIsStrict(text: String, expected: [UInt8]?) {
        #expect(decodeBase64(text) == expected)
    }

    @Test func decisionKeepsCallerKeysAndSendsDeterministicOrder() async throws {
        let transport = MockTransport { _ in
            HTTPResponse(
                statusCode: 200,
                body: Data(#"{"model":"m","answers":{"b":{"type":"noul","noul":0.5},"a":{"type":"noul","noul":1}}}"#
                    .utf8),
            )
        }
        let client = try Client(tasks: standardTasks(), environment: [envName: syntheticKey], transport: transport)
        let decision = try await client.decide(
            envSettings,
            task: "labels",
            state: "",
            questions: ["b": "B?", "a": "A?"],
        )
        #expect(decision.answers == ["a": 1, "b": 0.5])
        let request = try #require(transport.requests.first)
        let payload = try #require(sentPayload(request).objectValue)
        #expect(payload.entries.map(\.key) == ["model", "state", "questions"])
        #expect(payload["questions"]?.objectValue?.entries.map(\.key) == ["a", "b"])
    }

    @Test func crossProviderEnvironmentAndStoreIsolation() async throws {
        let vcEnv = ConnectionSettings(provider: .vercel, credentialSource: .environment)
        let rqEnv = ConnectionSettings(provider: .requesty, credentialSource: .environment)
        let orOnly = try Client(
            tasks: standardTasks(),
            environment: ["OPENROUTER_API_KEY": "or-env"],
            transport: MockTransport.rejecting(),
        )
        #expect(try orOnly.status(for: envSettings).keyAvailable)
        #expect(try !orOnly.status(for: vcEnv).keyAvailable)
        #expect(try !orOnly.status(for: rqEnv).keyAvailable)
        await expectFailure(failing(.missingKey), "vercel missing") { try await orOnly.testConnection(vcEnv) }
        await expectFailure(failing(.missingKey), "requesty missing") { try await orOnly.testConnection(rqEnv) }

        let rqOnly = try Client(
            tasks: standardTasks(),
            environment: ["REQUESTY_API_KEY": "rq-env"],
            transport: MockTransport.rejecting(),
        )
        #expect(try rqOnly.status(for: rqEnv).keyAvailable)
        #expect(try !rqOnly.status(for: envSettings).keyAvailable)
        #expect(try !rqOnly.status(for: vcEnv).keyAvailable)
        await expectFailure(failing(.missingKey), "or missing for rq") { try await rqOnly.testConnection(envSettings) }
        await expectFailure(failing(.missingKey), "vc missing for rq") { try await rqOnly.testConnection(vcEnv) }

        let vcOnly = try Client(
            tasks: standardTasks(),
            environment: ["AI_GATEWAY_API_KEY": "vc-env"],
            transport: MockTransport.rejecting(),
        )
        #expect(try vcOnly.status(for: vcEnv).keyAvailable)
        #expect(try !vcOnly.status(for: envSettings).keyAvailable)
        #expect(try !vcOnly.status(for: rqEnv).keyAvailable)
        await expectFailure(failing(.missingKey), "or missing") { try await vcOnly.testConnection(envSettings) }
        await expectFailure(failing(.missingKey), "rq missing") { try await vcOnly.testConnection(rqEnv) }

        let transport = MockTransport { request in
            switch request.url.host {
            case "ai-gateway.vercel.sh":
                #expect(request.url.path == "/v1/credits")
                #expect(request.headers["Authorization"] == "Bearer vc-env")
                return HTTPResponse(statusCode: 200, body: Data(#"{"balance":"4.0","total_used":"1.0"}"#.utf8))
            case "router.requesty.ai":
                #expect(request.url.path == "/v1/models")
                #expect(request.headers["Authorization"] == "Bearer rq-env")
                return HTTPResponse(statusCode: 200, body: Data(#"{"data":[]}"#.utf8))
            default:
                #expect(request.url.host == "openrouter.ai")
                #expect(request.url.path == "/api/v1/key")
                #expect(request.headers["Authorization"] == "Bearer or-env")
                return acceptedKey
            }
        }
        let all = try Client(
            tasks: standardTasks(),
            environment: [
                "OPENROUTER_API_KEY": "or-env", "AI_GATEWAY_API_KEY": "vc-env", "REQUESTY_API_KEY": "rq-env",
            ],
            transport: transport,
        )
        try await all.testConnection(envSettings)
        try await all.testConnection(vcEnv)
        try await all.testConnection(rqEnv)
        #expect(transport.requests.count == 3)
    }

    @Test func crossProviderStoreAndTaskIsolation() async throws {
        let store = InMemoryKeyStore([.openrouter: "or-app"])
        let vcApp = ConnectionSettings(provider: .vercel, credentialSource: .appKey)
        let rqApp = ConnectionSettings(provider: .requesty, credentialSource: .appKey)
        let configureTransport = MockTransport { request in
            if request.url.host == "router.requesty.ai" {
                #expect(request.url.absoluteString == "https://router.requesty.ai/v1/models")
                #expect(request.headers["Authorization"] == "Bearer rq-app")
                return HTTPResponse(statusCode: 200, body: Data(#"{"data":[]}"#.utf8))
            }
            #expect(request.url.absoluteString == "https://ai-gateway.vercel.sh/v1/credits")
            #expect(request.headers["Authorization"] == "Bearer vc-app")
            return HTTPResponse(statusCode: 200, body: Data(#"{"balance":10}"#.utf8))
        }
        let storeClient = try Client(
            tasks: standardTasks(), keyStore: store, environment: [:], transport: configureTransport,
        )
        #expect(try await storeClient.configure(vcApp, apiKey: "vc-app") == vcApp)
        #expect(try await storeClient.configure(rqApp, apiKey: "rq-app") == rqApp)
        #expect(try store.getKey(for: .openrouter) == "or-app")
        #expect(try store.getKey(for: .vercel) == "vc-app")
        #expect(try store.getKey(for: .requesty) == "rq-app")

        let rejectingStore = RecordingStore(failing: true)
        let pinned = try Client(
            tasks: standardTasks(), keyStore: rejectingStore, environment: [:], transport: MockTransport.rejecting(),
        )
        await expectFailure(failing(.invalidTask), "vc complete") {
            try await pinned.complete(vcApp, task: "labels", messages: syntheticMessages)
        }
        await expectFailure(failing(.invalidTask), "vc embed") {
            try await pinned.embed(vcApp, task: "labels", texts: ["t"])
        }
        await expectFailure(failing(.invalidTask), "vc rerank") {
            try await pinned.rerank(vcApp, task: "labels", query: "q", documents: ["d"])
        }
        await expectFailure(failing(.invalidTask), "vc modelInfo") {
            try await pinned.modelInfo(provider: .vercel, task: "labels")
        }
        await expectFailure(failing(.invalidTask), "rq complete") {
            try await pinned.complete(rqApp, task: "labels", messages: syntheticMessages)
        }
        await expectFailure(failing(.invalidTask), "rq embed") {
            try await pinned.embed(rqApp, task: "labels", texts: ["t"])
        }
        await expectFailure(failing(.invalidTask), "rq modelInfo") {
            try await pinned.modelInfo(provider: .requesty, task: "labels")
        }
        #expect(rejectingStore.actions.isEmpty)
    }

    @Test func requestyPrivacyRejectedBeforeSchemaAndKeyLookup() async throws {
        let store = RecordingStore(failing: true)
        let transport = MockTransport.rejecting()
        let rqApp = ConnectionSettings(provider: .requesty, credentialSource: .appKey)
        let tasks = try [
            ModelTask(name: "deny", model: .level(.small), privacy: .noTraining),
            ModelTask(name: "zdr", model: .level(.small), privacy: .zdr),
            ModelTask(name: "deny_embed", model: .models([.requesty: pinnedModel]), privacy: .noTraining),
            ModelTask(name: "zdr_embed", model: .models([.requesty: pinnedModel]), privacy: .zdr),
        ]
        let client = try Client(tasks: tasks, keyStore: store, environment: [:], transport: transport)
        for name in ["deny", "zdr"] {
            await expectFailure(failing(.invalidRequest), "complete \(name)") {
                try await client.complete(rqApp, task: name, messages: syntheticMessages, schema: ["type": "array"])
            }
        }
        for name in ["deny_embed", "zdr_embed"] {
            await expectFailure(failing(.invalidRequest), "embed \(name)") {
                try await client.embed(rqApp, task: name, texts: ["t"])
            }
        }
        #expect(store.actions.isEmpty && transport.requests.isEmpty)
    }

    @Test func vercelPrivacyOptionsReachEmbedAndRerank() async throws {
        let recorded = OSAllocatedUnfairLock<[(JSONValue?, Bool)]>(initialState: [])
        let body = Data(#"{"error":{"type":"no_zdr_providers_available","message":"x"}}"#.utf8)
        let transport = MockTransport { request in
            let payload = try sentPayload(request).objectValue
            recorded.withLock {
                $0.append((payload?["providerOptions"], payload?.containsExactKey("provider") == true))
            }
            return HTTPResponse(statusCode: 400, body: body)
        }
        let vcEnv = ConnectionSettings(provider: .vercel, credentialSource: .environment)
        let tasks = try [
            ModelTask(name: "zdr", model: .models([.vercel: pinnedModel]), privacy: .zdr),
            ModelTask(name: "deny", model: .models([.vercel: pinnedModel]), privacy: .noTraining),
            ModelTask(name: "plain", model: .models([.vercel: pinnedModel])),
        ]
        let client = try Client(tasks: tasks, environment: ["AI_GATEWAY_API_KEY": syntheticKey], transport: transport)
        let expected: [(String, JSONValue?)] = [
            ("deny", ["gateway": ["disallowPromptTraining": true]]),
            ("plain", nil),
            ("zdr", ["gateway": ["zeroDataRetention": true]]),
        ]
        for (name, options) in expected {
            let calls: [() async throws -> Void] = [
                { _ = try await client.embed(vcEnv, task: name, texts: ["t"]) },
                { _ = try await client.rerank(vcEnv, task: name, query: "q", documents: ["d"]) },
            ]
            for call in calls {
                recorded.withLock { $0 = [] }
                await expectFailure(failing(.privacyUnavailable, statusCode: 400), name, call)
                let seen = recorded.withLock { $0 }
                #expect(seen.count == 1 && seen[0].0 == options && !seen[0].1, "\(name)")
            }
        }
    }

    @Test func vercelAnonymousCatalogErrorsRemapped() async throws {
        for status in [401, 402, 403] {
            let client = try Client(transport: ThrowingTransport(error: CamlockError(.timeout, statusCode: status)))
            await expectFailure(CamlockError(.providerError, statusCode: status), "vercel \(status)") {
                try await client.listModels(provider: .vercel, kind: .completion)
            }
        }
    }

    @Test func requestyAnonymousCatalogErrorsRemapped() async throws {
        for status in [401, 402, 403] {
            let client = try Client(transport: ThrowingTransport(error: CamlockError(.timeout, statusCode: status)))
            await expectFailure(CamlockError(.providerError, statusCode: status), "requesty \(status)") {
                try await client.listModels(provider: .requesty, kind: .completion)
            }
        }
    }
}
