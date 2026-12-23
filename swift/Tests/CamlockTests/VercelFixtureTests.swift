@testable import Camlock
import Foundation
import Testing

private let vercelBase = "https://ai-gateway.vercel.sh/v1"
private let vercelEnvName = "AI_GATEWAY_API_KEY"
private let vercelEnvSettings = ConnectionSettings(provider: .vercel, credentialSource: .environment)
private let vercelAppSettings = ConnectionSettings(provider: .vercel, credentialSource: .appKey)
private let vercelCatalogModel = "example/chat-model"
private let vercelEmbedTexts = ["Synthetic prompt one", "Synthetic prompt two"]
private let vercelRerankQuery = "Synthetic prompt query"
private let vercelRerankDocuments = ["Synthetic prompt one", "Synthetic prompt two", "Synthetic prompt three"]

private func vercelTasks() throws -> [ModelTask] {
    try [
        ModelTask(name: "summary", model: .level(.small)),
        ModelTask(name: "labels", model: .models([.vercel: pinnedModel])),
    ]
}

private func vercelEnvClient(_ transport: MockTransport, tasks: [ModelTask]? = nil) throws -> Client {
    try Client(tasks: tasks ?? vercelTasks(), environment: [vercelEnvName: syntheticKey], transport: transport)
}

private func expectVercelRequest(
    _ transport: MockTransport, method: HTTPMethod, path: String, timeout: TimeInterval, label: String,
    sourceLocation: SourceLocation = #_sourceLocation,
) throws -> HTTPRequest {
    let requests = transport.requests
    try #require(requests.count == 1, "\(label)", sourceLocation: sourceLocation)
    let request = requests[0]
    #expect(request.method == method, "\(label)", sourceLocation: sourceLocation)
    #expect(request.url.absoluteString == vercelBase + path, "\(label)", sourceLocation: sourceLocation)
    #expect(request.headers["Authorization"] == "Bearer \(syntheticKey)", sourceLocation: sourceLocation)
    #expect(request.headers["Accept-Encoding"] == "identity", sourceLocation: sourceLocation)
    #expect(request.timeout == timeout, "\(label)", sourceLocation: sourceLocation)
    return request
}

private func vercelCatalogTransport(_ item: JSONObject) throws -> MockTransport {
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

private func checkVercelCatalogRequests(_ transport: MockTransport, _ item: JSONObject, timeout: TimeInterval) throws {
    let label = caseName(item)
    let responses = try #require(item["responses"]?.objectValue)
    #expect(transport.requests.count == responses.count, "\(label)")
    for request in transport.requests {
        #expect(request.method == .get)
        #expect(request.url.absoluteString == "\(vercelBase)/models", "\(label)")
        #expect(request.headers["Authorization"] == nil)
        #expect(request.body == nil)
        #expect(request.timeout == timeout)
        #expect(!request.url.absoluteString.contains(syntheticKey))
    }
}

private func callUnsupported(_ client: Client, operation: String) async throws {
    let options = [ChoiceOption(name: "a", description: "A"), ChoiceOption(name: "b", description: "B")]
    let batch = [BatchRequest(id: "item-1", messages: syntheticMessages)]
    switch operation {
    case "decide":
        _ = try await client.decide(vercelAppSettings, task: "missing", state: "s", questions: [:])
    case "choose":
        _ = try await client.choose(
            vercelAppSettings, task: "missing", state: "s", instructions: " ", options: Array(options.prefix(1)),
        )
    case "submit_batch":
        _ = try await client.submitBatch(
            vercelAppSettings, task: "missing", requests: batch, schema: ["type": "array"], timeout: 0,
        )
    case "batch_status":
        _ = try await client.batchStatus(vercelAppSettings, batchID: "../bad", timeout: 0)
    case "batch_results":
        _ = try await client.batchResults(
            vercelAppSettings, batchID: "../bad", schema: ["type": "array"], limit: 0, timeout: 0,
        )
    case "cancel_batch":
        _ = try await client.cancelBatch(vercelAppSettings, batchID: "../bad", timeout: 0)
    case "delete_batch":
        try await client.deleteBatch(vercelAppSettings, batchID: "../bad", timeout: 0)
    default:
        Issue.record("Unknown unsupported operation: \(operation)")
        throw CamlockError(.invalidRequest)
    }
}

struct VercelFixtureTests {
    @Test func vercelKeyChecks() async throws {
        for item in try vercelCases("key_checks") {
            let transport = try MockTransport(response: fixtureResponse(item))
            let client = try vercelEnvClient(transport)
            if let expected = try expectedError(item) {
                await expectFailure(expected, caseName(item)) { try await client.testConnection(vercelEnvSettings) }
            } else {
                try await client.testConnection(vercelEnvSettings)
            }
            let request = try expectVercelRequest(
                transport, method: .get, path: "/credits", timeout: 10, label: caseName(item),
            )
            #expect(request.body == nil)
        }
    }

    @Test func vercelKeyStatusResponses() async throws {
        for item in try vercelCases("key_status_responses") {
            let transport = try MockTransport(response: fixtureResponse(item))
            let client = try vercelEnvClient(transport)
            if let expected = try expectedError(item) {
                await expectFailure(expected, caseName(item)) { try await client.keyStatus(vercelEnvSettings) }
            } else {
                let expected = try #require(item["expected"]?.objectValue)
                let status = try await client.keyStatus(vercelEnvSettings)
                #expect(expected["kind"]?.stringValue == "account_credits", "\(caseName(item))")
                #expect(
                    status == .accountCredits(AccountCreditsStatus(
                        provider: .vercel,
                        balance: finiteFloat(expected["balance"]),
                        totalUsed: finiteFloat(expected["total_used"]),
                    )),
                    "\(caseName(item))",
                )
                #expect(status.provider == .vercel, "\(caseName(item))")
            }
            _ = try expectVercelRequest(transport, method: .get, path: "/credits", timeout: 10, label: caseName(item))
        }
    }

    @Test func vercelModelInfoResponses() async throws {
        for item in try vercelCases("model_info_responses") {
            let arguments = item["arguments"]?.objectValue ?? [:]
            let model = arguments["model"]?.stringValue ?? vercelCatalogModel
            let privacy = try #require(Privacy(rawValue: arguments["privacy"]?.stringValue ?? "standard"))
            let task = try ModelTask(name: "catalog", model: .models([.vercel: model]), privacy: privacy)
            let store = RecordingStore(failing: true)
            let transport = try vercelCatalogTransport(item)
            let client = try Client(
                tasks: [task], keyStore: store, environment: [vercelEnvName: syntheticKey], transport: transport,
            )
            if let expected = try expectedError(item) {
                await expectFailure(expected, caseName(item)) {
                    try await client.modelInfo(provider: .vercel, task: "catalog")
                }
            } else {
                let info = try await client.modelInfo(provider: .vercel, task: "catalog")
                #expect(
                    try info == catalogInfo(#require(item["expected"]?.objectValue), provider: .vercel),
                    "\(caseName(item))",
                )
            }
            try checkVercelCatalogRequests(transport, item, timeout: 10)
            #expect(store.actions.isEmpty)
        }
    }

    @Test func vercelModelListResponses() async throws {
        for item in try vercelCases("model_list_responses") {
            let arguments = try #require(item["arguments"]?.objectValue)
            let kind = try #require(arguments["kind"]?.stringValue.flatMap(RequestKind.init(rawValue:)))
            let privacy = try #require(Privacy(rawValue: arguments["privacy"]?.stringValue ?? "standard"))
            let store = RecordingStore(failing: true)
            let transport = try vercelCatalogTransport(item)
            let client = try Client(
                keyStore: store, environment: [vercelEnvName: syntheticKey], transport: transport,
            )
            if let expected = try expectedError(item) {
                await expectFailure(expected, caseName(item)) {
                    try await client.listModels(provider: .vercel, kind: kind, privacy: privacy)
                }
            } else {
                let models = try await client.listModels(provider: .vercel, kind: kind, privacy: privacy)
                let expected = try #require(item["expected"]?.arrayValue).map {
                    try catalogInfo(#require($0.objectValue), provider: .vercel)
                }
                #expect(models == expected, "\(caseName(item))")
            }
            try checkVercelCatalogRequests(transport, item, timeout: 30)
            #expect(store.actions.isEmpty)
        }
    }

    @Test func vercelHttpErrors() async throws {
        for item in try vercelCases("http_errors") {
            var response = try fixtureResponse(item)
            if item["body"] == nil {
                response = HTTPResponse(
                    statusCode: response.statusCode, headers: response.headers, body: Data(syntheticKey.utf8),
                )
            }
            let client = try vercelEnvClient(MockTransport(response: response))
            let expected = try #require(try expectedError(item))
            await expectFailure(expected, caseName(item)) {
                try await client.complete(vercelEnvSettings, task: "summary", messages: syntheticMessages)
            }
        }
    }

    @Test func vercelCompletionChoices() async throws {
        for item in try vercelCases("completion_choices") {
            let body: JSONObject = try ["model": .string(servingModel), "choices": [#require(item["choice"])]]
            let client = try vercelEnvClient(MockTransport(response: HTTPResponse(
                statusCode: 200,
                body: jsonData(.object(body)),
            )))
            let code = try #require(item["error"]?.stringValue.flatMap(ErrorCode.init(rawValue:)))
            await expectFailure(CamlockError(code, statusCode: 200), caseName(item)) {
                try await client.complete(vercelEnvSettings, task: "summary", messages: syntheticMessages)
            }
        }
    }

    @Test func vercelCompletionResponses() async throws {
        for item in try vercelCases("completion_responses") {
            let client = try vercelEnvClient(MockTransport(response: fixtureResponse(item)))
            let expected = try #require(try expectedError(item))
            await expectFailure(expected, caseName(item)) {
                try await client.complete(vercelEnvSettings, task: "summary", messages: syntheticMessages)
            }
        }
    }

    @Test func vercelRequestOptions() async throws {
        for item in try vercelCases("request_options") {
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
                    vercelAppSettings, task: "summary", messages: syntheticMessages, reasoningEffort: effort,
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
        }
    }

    @Test func vercelUsage() async throws {
        for item in try vercelCases("usage") {
            var body = chatBody()
            if let usage = item["usage"] {
                body = replacing(body, "usage", with: usage)
            }
            let client = try vercelEnvClient(MockTransport(response: HTTPResponse(
                statusCode: 200,
                body: jsonData(.object(body)),
            )))
            let completion = try await client.complete(vercelEnvSettings, task: "summary", messages: syntheticMessages)
            #expect(completion == Completion(
                provider: .vercel, model: servingModel, text: "Synthetic answer", parsed: nil,
                usage: expectedUsage(item["expected"]),
            ))
        }
    }

    @Test func vercelEmbeddingResponses() async throws {
        for item in try vercelCases("embedding_responses") {
            let arguments = item["arguments"]?.objectValue ?? [:]
            let dimensions = integerValue(arguments["dimensions"])
            let inputType = arguments["input_type"]?.stringValue
            let transport = try MockTransport(response: fixtureResponse(item))
            let client = try vercelEnvClient(transport)
            let call = {
                try await client.embed(
                    vercelEnvSettings, task: "labels", texts: vercelEmbedTexts, dimensions: dimensions,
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
                    provider: .vercel, model: model, vectors: vectors,
                    dimensions: #require(integerValue(expected["dimensions"])), usage: expectedUsage(expected["usage"]),
                ), "\(caseName(item))")
            }
            let request = try expectVercelRequest(
                transport, method: .post, path: "/embeddings", timeout: 60, label: caseName(item),
            )
            let base: JSONObject = [
                "model": .string(pinnedModel), "input": .array(vercelEmbedTexts.map(JSONValue.string)),
                "encoding_format": "base64",
            ]
            try expectPayload(request, merged(base, arguments), label: caseName(item))
        }
    }

    @Test func vercelRerankResponses() async throws {
        for item in try vercelCases("rerank_responses") {
            let topN = integerValue(item["arguments"]?.objectValue?["top_n"])
            let transport = try MockTransport(response: fixtureResponse(item))
            let client = try vercelEnvClient(transport)
            let call = {
                try await client.rerank(
                    vercelEnvSettings, task: "labels", query: vercelRerankQuery, documents: vercelRerankDocuments,
                    topN: topN,
                )
            }
            if let expected = try expectedError(item) {
                await expectFailure(expected, caseName(item), call)
            } else {
                let expected = try #require(item["expected"]?.objectValue)
                let results = try #require(expected["results"]?.arrayValue).map { value in
                    let result = try #require(value.objectValue)
                    return try RankedDocument(
                        index: #require(integerValue(result["index"])),
                        relevanceScore: #require(finiteFloat(result["relevance_score"])),
                    )
                }
                let model = try #require(expected["model"]?.stringValue)
                #expect(try await call() == Ranking(
                    provider: .vercel, model: model, results: results, usage: expectedUsage(expected["usage"]),
                ), "\(caseName(item))")
            }
            let request = try expectVercelRequest(
                transport, method: .post, path: "/rerank", timeout: 30, label: caseName(item),
            )
            var sent: JSONObject = [
                "model": .string(pinnedModel), "query": .string(vercelRerankQuery),
                "documents": .array(vercelRerankDocuments.map(JSONValue.string)), "return_documents": false,
            ]
            if let topN {
                sent = replacing(
                    sent, "top_n", with: .number(JSONNumber(integer: min(topN, vercelRerankDocuments.count))),
                )
            }
            try expectPayload(request, sent, label: caseName(item))
        }
    }

    @Test func vercelStructuredCompletion() async throws {
        let structured = try #require(fixtureObject(named: "vercel")["structured"]?.objectValue)
        let schema = try #require(structured["schema"]?.objectValue)
        let validText = try #require(structured["valid_text"]?.stringValue)
        let expectedParsed = try #require(structured["expected"])
        let privacyCases: [(Privacy, JSONValue?)] = [
            (.standard, nil),
            (.noTraining, ["gateway": ["disallowPromptTraining": true]]),
            (.zdr, ["gateway": ["zeroDataRetention": true]]),
        ]
        for (privacy, expectedOptions) in privacyCases {
            let task = try ModelTask(name: "labels", model: .models([.vercel: pinnedModel]), privacy: privacy)
            let transport = try MockTransport(response: chatResponse(validText))
            let client = try vercelEnvClient(transport, tasks: [task])
            let completion = try await client.complete(
                vercelEnvSettings, task: "labels", messages: syntheticMessages, schema: schema,
            )
            #expect(completion.provider == .vercel)
            #expect(completion.text == validText)
            let parsed = try #require(completion.parsed)
            #expect(jsonEquivalent(.object(parsed), expectedParsed))
            let request = try #require(transport.requests.first)
            let payload = try #require(try sentPayload(request).objectValue)
            #expect(payload["model"] == .string(pinnedModel))
            #expect(!payload.containsExactKey("provider"))
            if let expectedOptions {
                #expect(payload["providerOptions"] == expectedOptions)
            } else {
                #expect(!payload.containsExactKey("providerOptions"))
            }
            #expect(payload["response_format"] == [
                "type": "json_schema",
                "json_schema": ["name": "camlock_response", "strict": true, "schema": .object(schema)],
            ])
        }
        for item in try #require(structured["invalid_text"]?.arrayValue) {
            let invalid = try #require(item.objectValue)
            let text = try #require(invalid["text"]?.stringValue)
            let transport = try MockTransport(response: chatResponse(text))
            let client = try vercelEnvClient(transport)
            await expectFailure(CamlockError(.invalidStructuredOutput, statusCode: 200), caseName(invalid)) {
                try await client.complete(
                    vercelEnvSettings, task: "labels", messages: syntheticMessages, schema: schema,
                )
            }
            #expect(transport.requests.count == 1)
        }
    }

    @Test func vercelUnsupportedOperations() async throws {
        let store = RecordingStore(failing: true)
        let transport = MockTransport.rejecting()
        let client = try Client(tasks: vercelTasks(), keyStore: store, environment: [:], transport: transport)
        for item in try vercelCases("unsupported_operations") {
            let operation = try #require(item["operation"]?.stringValue)
            let expected = try #require(try expectedError(item))
            await expectFailure(expected, caseName(item)) {
                try await callUnsupported(client, operation: operation)
            }
        }
        #expect(store.actions.isEmpty && transport.requests.isEmpty)
    }
}
