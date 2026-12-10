@testable import Camlock
import Foundation
import Testing

private let apiBase = "https://openrouter.ai/api"
private let catalogModel = "example/chat-model"
private let decisionState = "Synthetic prompt"
private let decisionQuestions = [
    "needs-review": "Does the record need more review?",
    "seen": "Has a reviewer already read the record?",
]
private let choiceInstructions = "Synthetic prompt: which team owns this?"
private let choiceOptions = [
    ChoiceOption(name: "account", description: "Synthetic prompt: sign-in and profile"),
    ChoiceOption(name: "frontend", description: "Synthetic prompt: screens and layout"),
    ChoiceOption(name: "payments", description: "Synthetic prompt: billing & refunds"),
]
private let embedTexts = ["Synthetic prompt one", "Synthetic prompt two"]
private let rerankQuery = "Synthetic prompt query"
private let rerankDocuments = ["Synthetic prompt one", "Synthetic prompt two", "Synthetic prompt three"]
private let modalities: [RequestKind: String] = [
    .completion: "text", .decision: "decisions", .embedding: "embeddings", .rerank: "rerank",
]

private func envClient(_ transport: MockTransport, tasks: [ModelTask]? = nil) throws -> Client {
    try Client(tasks: tasks ?? standardTasks(), environment: [envName: syntheticKey], transport: transport)
}

private func expectSingleRequest(
    _ transport: MockTransport, method: HTTPMethod, path: String, timeout: TimeInterval, label: String,
    sourceLocation: SourceLocation = #_sourceLocation,
) throws -> HTTPRequest {
    let requests = transport.requests
    try #require(requests.count == 1, "\(label)", sourceLocation: sourceLocation)
    let request = requests[0]
    #expect(request.method == method, "\(label)", sourceLocation: sourceLocation)
    #expect(request.url.absoluteString == apiBase + path, "\(label)", sourceLocation: sourceLocation)
    #expect(request.headers["Authorization"] == "Bearer \(syntheticKey)", sourceLocation: sourceLocation)
    #expect(request.headers["Accept-Encoding"] == "identity", sourceLocation: sourceLocation)
    #expect(request.timeout == timeout, "\(label)", sourceLocation: sourceLocation)
    return request
}

private func expectPayload(
    _ request: HTTPRequest, _ expected: JSONObject, label: String, sourceLocation: SourceLocation = #_sourceLocation,
) throws {
    let payload = try sentPayload(request)
    #expect(jsonEquivalent(payload, .object(expected)), "\(label): \(payload)", sourceLocation: sourceLocation)
}

private func merged(_ base: JSONObject, _ extra: JSONObject) -> JSONObject {
    extra.reduce(base) { replacing($0, $1.key, with: $1.value) }
}

private func catalogRoute(_ request: HTTPRequest) -> String {
    switch request.url.path {
    case "/api/v1/endpoints/zdr": "zdr"
    case "/api/v1/models": "list"
    default: "model"
    }
}

private func catalogInfo(_ expected: JSONObject) throws -> ModelInfo {
    let pricing = try #require(expected["pricing"]?.objectValue)
    func decimal(_ field: String) -> Decimal? {
        pricing[field]?.stringValue.flatMap { Decimal(string: $0, locale: Locale(identifier: "en_US_POSIX")) }
    }
    let kinds = try #require(expected["request_kinds"]?.arrayValue).map {
        try #require($0.stringValue.flatMap(RequestKind.init(rawValue:)))
    }
    return try ModelInfo(
        provider: .openrouter,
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

private func catalogTransport(_ item: JSONObject) throws -> MockTransport {
    let responses = try #require(item["responses"]?.objectValue)
    let label = caseName(item)
    return MockTransport { request in
        guard let response = responses[catalogRoute(request)]?.objectValue else {
            Issue.record("\(label): unexpected catalog request to \(request.url.absoluteString)")
            throw CamlockError(.networkError)
        }
        return try fixtureResponse(response)
    }
}

private func checkCatalogRequests(
    _ transport: MockTransport, _ item: JSONObject, urls: [String: String], timeout: TimeInterval,
) throws {
    let label = caseName(item)
    let responses = try #require(item["responses"]?.objectValue)
    #expect(transport.requests.map(catalogRoute).sorted() == responses.entries.map(\.key).sorted(), "\(label)")
    for request in transport.requests {
        #expect(request.method == .get)
        #expect(request.url.absoluteString == urls[catalogRoute(request)], "\(label)")
        #expect(request.headers["Authorization"] == nil)
        #expect(request.body == nil)
        #expect(request.timeout == timeout)
        #expect(!request.url.absoluteString.contains(syntheticKey))
    }
}

struct OpenRouterCoreFixtureTests {
    @Test func keyChecks() async throws {
        for item in try openRouterCases("key_checks") {
            let transport = try MockTransport(response: fixtureResponse(item))
            let client = try envClient(transport)
            if let expected = try expectedError(item) {
                await expectFailure(expected, caseName(item)) { try await client.testConnection(envSettings) }
            } else {
                try await client.testConnection(envSettings)
            }
            let request = try expectSingleRequest(
                transport, method: .get, path: "/v1/key", timeout: 10, label: caseName(item),
            )
            #expect(request.body == nil)
        }
    }

    @Test func keyStatusResponses() async throws {
        for item in try openRouterCases("key_status_responses") {
            let transport = try MockTransport(response: fixtureResponse(item))
            let client = try envClient(transport)
            if let expected = try expectedError(item) {
                await expectFailure(expected, caseName(item)) { try await client.keyStatus(envSettings) }
            } else {
                let expected = try #require(item["expected"]?.objectValue)
                let status = try await client.keyStatus(envSettings)
                #expect(
                    status == KeyStatus(
                        provider: .openrouter,
                        limit: finiteFloat(expected["limit"]),
                        remaining: finiteFloat(expected["remaining"]),
                        limitReset: expected["limit_reset"]?.stringValue,
                        usage: finiteFloat(expected["usage"]),
                        expiresAt: expected["expires_at"]?.stringValue,
                    ),
                    "\(caseName(item))",
                )
            }
            _ = try expectSingleRequest(transport, method: .get, path: "/v1/key", timeout: 10, label: caseName(item))
        }
    }

    @Test func modelInfoResponses() async throws {
        for item in try openRouterCases("model_info_responses") {
            let arguments = item["arguments"]?.objectValue ?? [:]
            let model = arguments["model"]?.stringValue ?? catalogModel
            let privacy = try #require(Privacy(rawValue: arguments["privacy"]?.stringValue ?? "standard"))
            let task = try ModelTask(name: "catalog", model: .models([.openrouter: model]), privacy: privacy)
            let transport = try catalogTransport(item)
            let client = try Client(
                tasks: [task], keyStore: RecordingStore(failing: true), environment: [envName: syntheticKey],
                transport: transport,
            )
            if let expected = try expectedError(item) {
                await expectFailure(expected, caseName(item)) {
                    try await client.modelInfo(provider: .openrouter, task: "catalog")
                }
            } else {
                let info = try await client.modelInfo(provider: .openrouter, task: "catalog")
                #expect(try info == catalogInfo(#require(item["expected"]?.objectValue)), "\(caseName(item))")
            }
            try checkCatalogRequests(
                transport, item,
                urls: ["model": "\(apiBase)/v1/model/\(model)", "zdr": "\(apiBase)/v1/endpoints/zdr"], timeout: 10,
            )
        }
    }

    @Test func modelListResponses() async throws {
        for item in try openRouterCases("model_list_responses") {
            let arguments = try #require(item["arguments"]?.objectValue)
            let kind = try #require(arguments["kind"]?.stringValue.flatMap(RequestKind.init(rawValue:)))
            let privacy = try #require(Privacy(rawValue: arguments["privacy"]?.stringValue ?? "standard"))
            let transport = try catalogTransport(item)
            let client = try Client(
                keyStore: RecordingStore(failing: true), environment: [envName: syntheticKey], transport: transport,
            )
            if let expected = try expectedError(item) {
                await expectFailure(expected, caseName(item)) {
                    try await client.listModels(provider: .openrouter, kind: kind, privacy: privacy)
                }
            } else {
                let models = try await client.listModels(provider: .openrouter, kind: kind, privacy: privacy)
                let expected = try #require(item["expected"]?.arrayValue).map {
                    try catalogInfo(#require($0.objectValue))
                }
                #expect(models == expected, "\(caseName(item))")
            }
            let modality = try #require(modalities[kind])
            try checkCatalogRequests(
                transport, item,
                urls: [
                    "list": "\(apiBase)/v1/models?output_modalities=\(modality)",
                    "zdr": "\(apiBase)/v1/endpoints/zdr",
                ],
                timeout: 30,
            )
        }
    }

    @Test func httpErrors() async throws {
        for item in try openRouterCases("http_errors") {
            var response = try fixtureResponse(item)
            if item["body"] == nil {
                response = HTTPResponse(
                    statusCode: response.statusCode, headers: response.headers, body: Data(syntheticKey.utf8),
                )
            }
            let client = try envClient(MockTransport(response: response))
            let expected = try #require(try expectedError(item))
            await expectFailure(expected, caseName(item)) {
                try await client.complete(envSettings, task: "summary", messages: syntheticMessages)
            }
        }
    }

    @Test func embeddedErrors() async throws {
        for item in try openRouterCases("embedded_errors") {
            let details = try #require(item["details"])
            var body = chatBody()
            var choices = try #require(body["choices"]?.arrayValue)
            switch item["field"]?.stringValue {
            case "top_level":
                body = replacing(body, "error", with: details)
            case "first_choice":
                let first = try #require(choices[0].objectValue)
                choices[0] = .object(replacing(first, "error", with: details))
                body = replacing(body, "choices", with: .array(choices))
            default:
                choices.append(["error": details])
                body = replacing(body, "choices", with: .array(choices))
            }
            let client = try envClient(MockTransport(response: HTTPResponse(
                statusCode: 200,
                body: jsonData(.object(body)),
            )))
            let code = try #require(item["error"]?.stringValue.flatMap(ErrorCode.init(rawValue:)))
            await expectFailure(CamlockError(code, statusCode: 200), caseName(item)) {
                try await client.complete(envSettings, task: "summary", messages: syntheticMessages)
            }
        }
    }

    @Test func completionChoices() async throws {
        for item in try openRouterCases("completion_choices") {
            let body: JSONObject = try ["model": .string(servingModel), "choices": [#require(item["choice"])]]
            let client = try envClient(MockTransport(response: HTTPResponse(
                statusCode: 200,
                body: jsonData(.object(body)),
            )))
            let code = try #require(item["error"]?.stringValue.flatMap(ErrorCode.init(rawValue:)))
            await expectFailure(CamlockError(code, statusCode: 200), caseName(item)) {
                try await client.complete(envSettings, task: "summary", messages: syntheticMessages)
            }
        }
    }

    @Test func completionResponses() async throws {
        for item in try openRouterCases("completion_responses") {
            let client = try envClient(MockTransport(response: fixtureResponse(item)))
            let expected = try #require(try expectedError(item))
            await expectFailure(expected, caseName(item)) {
                try await client.complete(envSettings, task: "summary", messages: syntheticMessages)
            }
        }
    }

    @Test func requestOptions() async throws {
        for item in try openRouterCases("request_options") {
            let options = try #require(item["options"]?.objectValue)
            if unrepresentableFixtureCases["request_options", default: []].contains(caseName(item)) {
                #expect(requestOptions(options) == nil, "\(caseName(item)) is representable")
                #expect(item["error"]?.stringValue == "invalid_request", "\(caseName(item))")
                continue
            }
            let (effort, maxTokens) = try #require(requestOptions(options), "\(caseName(item))")
            let transport = try MockTransport(response: chatResponse())
            let store = RecordingStore(syntheticKey)
            let client = try Client(tasks: standardTasks(), keyStore: store, environment: [:], transport: transport)
            let call = {
                try await client.complete(
                    appSettings, task: "summary", messages: syntheticMessages, reasoningEffort: effort,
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

    private func requestOptions(_ options: JSONObject) -> (ReasoningEffort?, Int?)? {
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

    @Test func usage() async throws {
        for item in try openRouterCases("usage") {
            var body = chatBody()
            if let usage = item["usage"] {
                body = replacing(body, "usage", with: usage)
            }
            let client = try envClient(MockTransport(response: HTTPResponse(
                statusCode: 200,
                body: jsonData(.object(body)),
            )))
            let completion = try await client.complete(envSettings, task: "summary", messages: syntheticMessages)
            #expect(completion.usage == expectedUsage(item["expected"]), "\(caseName(item))")
            #expect(completion == Completion(
                provider: .openrouter, model: servingModel, text: "Synthetic answer", parsed: nil,
                usage: expectedUsage(item["expected"]),
            ))
        }
    }

    @Test func decisionResponses() async throws {
        for item in try openRouterCases("decision_responses") {
            let transport = try MockTransport(response: fixtureResponse(item))
            let client = try envClient(transport)
            let call = {
                try await client.decide(envSettings, task: "labels", state: decisionState, questions: decisionQuestions)
            }
            if let expected = try expectedError(item) {
                await expectFailure(expected, caseName(item), call)
            } else {
                var answers: [String: Double] = [:]
                for entry in try #require(item["answers"]?.objectValue) {
                    answers[entry.key] = finiteFloat(entry.value)
                }
                let model = try #require(item["body"]?.objectValue?["model"]?.stringValue)
                let decision = try await call()
                #expect(decision == Decision(
                    provider: .openrouter, model: model, answers: answers, usage: expectedUsage(item["usage"]),
                ))
            }
            let request = try expectSingleRequest(
                transport, method: .post, path: "/alpha/decisions", timeout: 10, label: caseName(item),
            )
            try expectPayload(request, [
                "model": .string(pinnedModel),
                "state": .string(decisionState),
                "questions": [
                    "needs-review": ["type": "noul", "instructions": "Does the record need more review?"],
                    "seen": ["type": "noul", "instructions": "Has a reviewer already read the record?"],
                ],
            ], label: caseName(item))
        }
    }

    @Test func choiceResponses() async throws {
        for item in try openRouterCases("choice_responses") {
            let transport = try MockTransport(response: fixtureResponse(item))
            let client = try envClient(transport)
            let call = {
                try await client.choose(
                    envSettings, task: "labels", state: decisionState, instructions: choiceInstructions,
                    options: choiceOptions,
                )
            }
            if let expected = try expectedError(item) {
                await expectFailure(expected, caseName(item), call)
            } else {
                let expected = try #require(item["expected"]?.objectValue)
                let probabilities = try #require(expected["probabilities"]?.objectValue)
                let model = try #require(item["body"]?.objectValue?["model"]?.stringValue)
                let choice = try await call()
                #expect(try choice == Choice(
                    provider: .openrouter, model: model, winner: #require(expected["winner"]?.stringValue),
                    probabilities: choiceOptions.map {
                        try OptionProbability(
                            option: $0.name,
                            probability: #require(finiteFloat(probabilities[$0.name])),
                        )
                    },
                    usage: expectedUsage(expected["usage"]),
                ))
                #expect(choice.probabilities.map(\.option) == choiceOptions.map(\.name))
            }
            let request = try expectSingleRequest(
                transport, method: .post, path: "/alpha/decisions", timeout: 10, label: caseName(item),
            )
            let criteria = orderedObject(choiceOptions.map { ($0.name, .string($0.description)) })
            try expectPayload(request, [
                "model": .string(pinnedModel),
                "state": .string(decisionState),
                "questions": [
                    "choice": [
                        "type": "choice",
                        "instructions": .string(choiceInstructions),
                        "criteria": .object(criteria),
                    ],
                ],
            ], label: caseName(item))
        }
    }

    @Test func embeddingResponses() async throws {
        for item in try openRouterCases("embedding_responses") {
            let arguments = item["arguments"]?.objectValue ?? [:]
            let dimensions = integerValue(arguments["dimensions"])
            let inputType = arguments["input_type"]?.stringValue
            let transport = try MockTransport(response: fixtureResponse(item))
            let client = try envClient(transport)
            let call = {
                try await client.embed(
                    envSettings, task: "labels", texts: embedTexts, dimensions: dimensions, inputType: inputType,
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
                    provider: .openrouter, model: model, vectors: vectors,
                    dimensions: #require(integerValue(expected["dimensions"])), usage: expectedUsage(expected["usage"]),
                ), "\(caseName(item))")
            }
            let request = try expectSingleRequest(
                transport, method: .post, path: "/v1/embeddings", timeout: 60, label: caseName(item),
            )
            let base: JSONObject = [
                "model": .string(pinnedModel), "input": .array(embedTexts.map(JSONValue.string)),
                "encoding_format": "base64",
            ]
            try expectPayload(request, merged(base, arguments), label: caseName(item))
        }
    }

    @Test func rerankResponses() async throws {
        for item in try openRouterCases("rerank_responses") {
            let topN = integerValue(item["arguments"]?.objectValue?["top_n"])
            let transport = try MockTransport(response: fixtureResponse(item))
            let client = try envClient(transport)
            let call = {
                try await client.rerank(
                    envSettings, task: "labels", query: rerankQuery, documents: rerankDocuments, topN: topN,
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
                let model = try #require(item["body"]?.objectValue?["model"]?.stringValue)
                #expect(try await call() == Ranking(
                    provider: .openrouter, model: model, results: results, usage: expectedUsage(expected["usage"]),
                ), "\(caseName(item))")
            }
            let request = try expectSingleRequest(
                transport, method: .post, path: "/v1/rerank", timeout: 30, label: caseName(item),
            )
            var sent: JSONObject = [
                "model": .string(pinnedModel), "query": .string(rerankQuery),
                "documents": .array(rerankDocuments.map(JSONValue.string)),
            ]
            if let topN {
                sent = replacing(sent, "top_n", with: .number(JSONNumber(integer: min(topN, rerankDocuments.count))))
            }
            try expectPayload(request, sent, label: caseName(item))
        }
    }

    @Test func structuredCompletion() async throws {
        let structured = try #require(fixtureObject(named: "openrouter")["structured"]?.objectValue)
        let schema = try #require(structured["schema"]?.objectValue)
        let validText = try #require(structured["valid_text"]?.stringValue)
        let transport = try MockTransport(response: chatResponse(validText))
        let client = try envClient(transport)
        let completion = try await client.complete(
            envSettings, task: "labels", messages: syntheticMessages, schema: schema,
        )
        #expect(completion.text == validText)
        let parsed = try #require(completion.parsed)
        let expectedParsed = try #require(structured["expected"])
        #expect(jsonEquivalent(.object(parsed), expectedParsed))
        let request = try #require(transport.requests.first)
        let payload = try #require(try sentPayload(request).objectValue)
        #expect(payload["model"] == .string(pinnedModel))
        #expect(payload["provider"] == ["require_parameters": true])
        #expect(payload["response_format"] == [
            "type": "json_schema",
            "json_schema": ["name": "camlock_response", "strict": true, "schema": .object(schema)],
        ])
        for item in try #require(structured["invalid_text"]?.arrayValue) {
            let invalid = try #require(item.objectValue)
            let text = try #require(invalid["text"]?.stringValue)
            let transport = try MockTransport(response: chatResponse(text))
            let client = try envClient(transport)
            await expectFailure(CamlockError(.invalidStructuredOutput, statusCode: 200), caseName(invalid)) {
                try await client.complete(envSettings, task: "labels", messages: syntheticMessages, schema: schema)
            }
            #expect(transport.requests.count == 1)
        }
    }
}
