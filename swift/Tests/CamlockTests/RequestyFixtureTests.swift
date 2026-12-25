@testable import Camlock
import Foundation
import Testing

private let requestyBase = "https://router.requesty.ai/v1"
private let requestyEnvName = "REQUESTY_API_KEY"
private let requestyEnvSettings = ConnectionSettings(provider: .requesty, credentialSource: .environment)
private let requestyAppSettings = ConnectionSettings(provider: .requesty, credentialSource: .appKey)
private let requestyCatalogModel = "example/chat-model"
private let requestyEmbedTexts = ["Synthetic prompt one", "Synthetic prompt two"]

private func requestyTasks() throws -> [ModelTask] {
    try [
        ModelTask(name: "summary", model: .level(.small)),
        ModelTask(name: "labels", model: .models([.requesty: pinnedModel])),
    ]
}

private func requestyEnvClient(_ transport: MockTransport, tasks: [ModelTask]? = nil) throws -> Client {
    try Client(tasks: tasks ?? requestyTasks(), environment: [requestyEnvName: syntheticKey], transport: transport)
}

private func expectRequestyRequest(
    _ transport: MockTransport, method: HTTPMethod, path: String, timeout: TimeInterval, label: String,
    sourceLocation: SourceLocation = #_sourceLocation,
) throws -> HTTPRequest {
    let requests = transport.requests
    try #require(requests.count == 1, "\(label)", sourceLocation: sourceLocation)
    let request = requests[0]
    #expect(request.method == method, "\(label)", sourceLocation: sourceLocation)
    #expect(request.url.absoluteString == requestyBase + path, "\(label)", sourceLocation: sourceLocation)
    #expect(request.headers["Authorization"] == "Bearer \(syntheticKey)", sourceLocation: sourceLocation)
    #expect(request.headers["Accept-Encoding"] == "identity", sourceLocation: sourceLocation)
    #expect(request.timeout == timeout, "\(label)", sourceLocation: sourceLocation)
    return request
}

private func requestyCatalogTransport(_ item: JSONObject) throws -> MockTransport {
    let responses = try #require(item["responses"]?.objectValue)
    let label = caseName(item)
    return MockTransport { request in
        guard request.url.path == "/v1/models", let response = responses["list"]?.objectValue else {
            Issue.record("\(label): unexpected catalog request to \(request.url.absoluteString)")
            throw CamlockError(.networkError)
        }
        return try fixtureResponse(response)
    }
}

private func checkRequestyCatalogRequests(
    _ transport: MockTransport, _ item: JSONObject, timeout: TimeInterval,
) throws {
    let label = caseName(item)
    let responses = try #require(item["responses"]?.objectValue)
    #expect(transport.requests.count == responses.count, "\(label)")
    for request in transport.requests {
        #expect(request.method == .get)
        #expect(request.url.absoluteString == "\(requestyBase)/models", "\(label)")
        #expect(request.headers["Authorization"] == nil)
        #expect(request.body == nil)
        #expect(request.timeout == timeout)
        #expect(!request.url.absoluteString.contains(syntheticKey))
    }
}

private func callRequestyUnsupported(_ client: Client, operation: String) async throws {
    let options = [ChoiceOption(name: "a", description: "A"), ChoiceOption(name: "b", description: "B")]
    let batch = [BatchRequest(id: "item-1", messages: syntheticMessages)]
    switch operation {
    case "key_status":
        _ = try await client.keyStatus(requestyAppSettings)
    case "rerank":
        _ = try await client.rerank(requestyAppSettings, task: "missing", query: " ", documents: [], topN: 0)
    case "decide":
        _ = try await client.decide(requestyAppSettings, task: "missing", state: "s", questions: [:])
    case "choose":
        _ = try await client.choose(
            requestyAppSettings, task: "missing", state: "s", instructions: " ", options: Array(options.prefix(1)),
        )
    case "submit_batch":
        _ = try await client.submitBatch(
            requestyAppSettings, task: "missing", requests: batch, schema: ["type": "array"], timeout: 0,
        )
    case "batch_status":
        _ = try await client.batchStatus(requestyAppSettings, batchID: "batch-1")
    case "batch_results":
        _ = try await client.batchResults(
            requestyAppSettings, batchID: "batch-1", schema: ["type": "array"], limit: 1,
        )
    case "cancel_batch":
        _ = try await client.cancelBatch(requestyAppSettings, batchID: "batch-1")
    case "delete_batch":
        try await client.deleteBatch(requestyAppSettings, batchID: "batch-1")
    default:
        Issue.record("Unknown unsupported operation: \(operation)")
        throw CamlockError(.invalidRequest)
    }
}

struct RequestyFixtureTests {
    @Test func requestyKeyChecks() async throws {
        for item in try requestyCases("key_checks") {
            let transport = try MockTransport(response: fixtureResponse(item))
            let client = try requestyEnvClient(transport)
            if let expected = try expectedError(item) {
                await expectFailure(expected, caseName(item)) { try await client.testConnection(requestyEnvSettings) }
            } else {
                try await client.testConnection(requestyEnvSettings)
            }
            let request = try expectRequestyRequest(
                transport, method: .get, path: "/models", timeout: 10, label: caseName(item),
            )
            #expect(request.body == nil)
        }
    }

    @Test func requestyModelInfoResponses() async throws {
        for item in try requestyCases("model_info_responses") {
            let arguments = item["arguments"]?.objectValue ?? [:]
            let model = arguments["model"]?.stringValue ?? requestyCatalogModel
            let privacy = try #require(Privacy(rawValue: arguments["privacy"]?.stringValue ?? "standard"))
            let task = try ModelTask(name: "catalog", model: .models([.requesty: model]), privacy: privacy)
            let store = RecordingStore(failing: true)
            let transport = try requestyCatalogTransport(item)
            let client = try Client(
                tasks: [task], keyStore: store, environment: [requestyEnvName: syntheticKey], transport: transport,
            )
            if let expected = try expectedError(item) {
                await expectFailure(expected, caseName(item)) {
                    try await client.modelInfo(provider: .requesty, task: "catalog")
                }
            } else {
                let info = try await client.modelInfo(provider: .requesty, task: "catalog")
                #expect(
                    try info == catalogInfo(#require(item["expected"]?.objectValue), provider: .requesty),
                    "\(caseName(item))",
                )
            }
            try checkRequestyCatalogRequests(transport, item, timeout: 10)
            #expect(store.actions.isEmpty)
        }
    }

    @Test func requestyModelListResponses() async throws {
        for item in try requestyCases("model_list_responses") {
            let arguments = try #require(item["arguments"]?.objectValue)
            let kind = try #require(arguments["kind"]?.stringValue.flatMap(RequestKind.init(rawValue:)))
            let privacy = try #require(Privacy(rawValue: arguments["privacy"]?.stringValue ?? "standard"))
            let store = RecordingStore(failing: true)
            let transport = try requestyCatalogTransport(item)
            let client = try Client(
                keyStore: store, environment: [requestyEnvName: syntheticKey], transport: transport,
            )
            if let expected = try expectedError(item) {
                await expectFailure(expected, caseName(item)) {
                    try await client.listModels(provider: .requesty, kind: kind, privacy: privacy)
                }
            } else {
                let models = try await client.listModels(provider: .requesty, kind: kind, privacy: privacy)
                let expected = try #require(item["expected"]?.arrayValue).map {
                    try catalogInfo(#require($0.objectValue), provider: .requesty)
                }
                #expect(models == expected, "\(caseName(item))")
            }
            try checkRequestyCatalogRequests(transport, item, timeout: 30)
            #expect(store.actions.isEmpty)
        }
    }

    @Test func requestyHttpErrors() async throws {
        for item in try requestyCases("http_errors") {
            var response = try fixtureResponse(item)
            if item["body"] == nil {
                response = HTTPResponse(
                    statusCode: response.statusCode, headers: response.headers, body: Data(syntheticKey.utf8),
                )
            }
            let client = try requestyEnvClient(MockTransport(response: response))
            let expected = try #require(try expectedError(item))
            await expectFailure(expected, caseName(item)) {
                try await client.complete(requestyEnvSettings, task: "summary", messages: syntheticMessages)
            }
        }
    }

    @Test func requestyCompletionChoices() async throws {
        for item in try requestyCases("completion_choices") {
            let body: JSONObject = try ["model": .string(servingModel), "choices": [#require(item["choice"])]]
            let client = try requestyEnvClient(MockTransport(response: HTTPResponse(
                statusCode: 200,
                body: jsonData(.object(body)),
            )))
            let code = try #require(item["error"]?.stringValue.flatMap(ErrorCode.init(rawValue:)))
            await expectFailure(CamlockError(code, statusCode: 200), caseName(item)) {
                try await client.complete(requestyEnvSettings, task: "summary", messages: syntheticMessages)
            }
        }
    }

    @Test func requestyCompletionResponses() async throws {
        for item in try requestyCases("completion_responses") {
            let client = try requestyEnvClient(MockTransport(response: fixtureResponse(item)))
            let expected = try #require(try expectedError(item))
            await expectFailure(expected, caseName(item)) {
                try await client.complete(requestyEnvSettings, task: "summary", messages: syntheticMessages)
            }
        }
    }

    @Test func requestyRequestOptions() async throws {
        for item in try requestyCases("request_options") {
            let options = try #require(item["options"]?.objectValue)
            if unrepresentableFixtureCases["request_options", default: []].contains(caseName(item)) {
                #expect(parseRequestOptions(options) == nil, "\(caseName(item)) is representable")
                #expect(item["error"]?.stringValue == "invalid_request", "\(caseName(item))")
                continue
            }
            let (effort, maxTokens) = try #require(parseRequestOptions(options), "\(caseName(item))")
            let privacy = try #require(Privacy(rawValue: item["privacy"]?.stringValue ?? "standard"))
            let tasks = try [ModelTask(name: "summary", model: .level(.small), privacy: privacy)]
            let transport = try MockTransport(response: chatResponse())
            let store = RecordingStore(syntheticKey)
            let client = try Client(tasks: tasks, keyStore: store, environment: [:], transport: transport)
            let call = {
                try await client.complete(
                    requestyAppSettings, task: "summary", messages: syntheticMessages, reasoningEffort: effort,
                    maxOutputTokens: maxTokens,
                )
            }
            if let expected = try expectedError(item) {
                await expectFailure(expected, caseName(item), call)
                #expect(transport.requests.isEmpty && store.actions.isEmpty)
                continue
            }
            _ = try await call()
            let request = try #require(transport.requests.first)
            let base: JSONObject = [
                "model": "openai/gpt-5.6-luna",
                "stream": false,
                "messages": [
                    ["role": "system", "content": "Keep it short."],
                    ["role": "user", "content": "Synthetic prompt"],
                ],
            ]
            try expectPayload(request, merged(base, #require(item["payload"]?.objectValue)), label: caseName(item))
            let sent = try #require(try sentPayload(request).objectValue)
            #expect(!sent.containsExactKey("reasoning"), "\(caseName(item))")
        }
    }

    @Test func requestyUsage() async throws {
        for item in try requestyCases("usage") {
            var body = chatBody()
            if let usage = item["usage"] {
                body = replacing(body, "usage", with: usage)
            }
            let client = try requestyEnvClient(MockTransport(response: HTTPResponse(
                statusCode: 200,
                body: jsonData(.object(body)),
            )))
            let completion = try await client.complete(
                requestyEnvSettings, task: "summary", messages: syntheticMessages,
            )
            #expect(completion == Completion(
                provider: .requesty, model: servingModel, text: "Synthetic answer", parsed: nil,
                usage: expectedUsage(item["expected"]),
            ))
        }
    }

    @Test func requestyEmbeddingResponses() async throws {
        for item in try requestyCases("embedding_responses") {
            let arguments = item["arguments"]?.objectValue ?? [:]
            let dimensions = integerValue(arguments["dimensions"])
            let inputType = arguments["input_type"]?.stringValue
            let transport = try MockTransport(response: fixtureResponse(item))
            let client = try requestyEnvClient(transport)
            let call = {
                try await client.embed(
                    requestyEnvSettings, task: "labels", texts: requestyEmbedTexts, dimensions: dimensions,
                    inputType: inputType,
                )
            }
            if let expected = try expectedError(item) {
                await expectFailure(expected, caseName(item), call)
            } else {
                let expected = try #require(item["expected"]?.objectValue)
                let vectors = try #require(expected["vectors"]?.arrayValue).map { vector in
                    try #require(vector.arrayValue).map { try #require(finiteFloat($0)) }
                }
                let model = try #require(item["body"]?.objectValue?["model"]?.stringValue)
                #expect(try await call() == Embeddings(
                    provider: .requesty, model: model, vectors: vectors,
                    dimensions: #require(integerValue(expected["dimensions"])), usage: expectedUsage(expected["usage"]),
                ), "\(caseName(item))")
            }
            let request = try expectRequestyRequest(
                transport, method: .post, path: "/embeddings", timeout: 60, label: caseName(item),
            )
            let base: JSONObject = [
                "model": .string(pinnedModel), "input": .array(requestyEmbedTexts.map(JSONValue.string)),
                "encoding_format": "base64",
            ]
            try expectPayload(request, merged(base, arguments), label: caseName(item))
        }
    }

    @Test func requestyStructuredCompletion() async throws {
        let structured = try #require(fixtureObject(named: "requesty")["structured"]?.objectValue)
        let schema = try #require(structured["schema"]?.objectValue)
        let validText = try #require(structured["valid_text"]?.stringValue)
        let expectedParsed = try #require(structured["expected"])
        let task = try ModelTask(name: "labels", model: .models([.requesty: pinnedModel]))
        let transport = try MockTransport(response: chatResponse(validText))
        let client = try requestyEnvClient(transport, tasks: [task])
        let completion = try await client.complete(
            requestyEnvSettings, task: "labels", messages: syntheticMessages, schema: schema,
        )
        #expect(completion.provider == .requesty)
        #expect(completion.text == validText)
        let parsed = try #require(completion.parsed)
        #expect(jsonEquivalent(.object(parsed), expectedParsed))
        let request = try #require(transport.requests.first)
        let payload = try #require(try sentPayload(request).objectValue)
        #expect(payload["model"] == .string(pinnedModel))
        #expect(!payload.containsExactKey("provider"))
        #expect(!payload.containsExactKey("providerOptions"))
        #expect(payload["response_format"] == [
            "type": "json_schema",
            "json_schema": ["name": "camlock_response", "strict": true, "schema": .object(schema)],
        ])
        for item in try #require(structured["invalid_text"]?.arrayValue) {
            let invalid = try #require(item.objectValue)
            let text = try #require(invalid["text"]?.stringValue)
            let invalidTransport = try MockTransport(response: chatResponse(text))
            let invalidClient = try requestyEnvClient(invalidTransport)
            await expectFailure(CamlockError(.invalidStructuredOutput, statusCode: 200), caseName(invalid)) {
                try await invalidClient.complete(
                    requestyEnvSettings, task: "labels", messages: syntheticMessages, schema: schema,
                )
            }
            #expect(invalidTransport.requests.count == 1)
        }
    }

    @Test func requestyUnsupportedOperations() async throws {
        let store = RecordingStore(failing: true)
        let transport = MockTransport.rejecting()
        let client = try Client(tasks: requestyTasks(), keyStore: store, environment: [:], transport: transport)
        for item in try requestyCases("unsupported_operations") {
            let operation = try #require(item["operation"]?.stringValue)
            let expected = try #require(try expectedError(item))
            await expectFailure(expected, caseName(item)) {
                try await callRequestyUnsupported(client, operation: operation)
            }
        }
        #expect(store.actions.isEmpty && transport.requests.isEmpty)
    }
}
