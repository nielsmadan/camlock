@testable import Camlock
import Foundation
import Testing

let specFixtures = URL(fileURLWithPath: #filePath)
    .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
    .deletingLastPathComponent().appendingPathComponent("spec/fixtures")

func fixtureObject(named name: String) throws -> JSONObject {
    let url = specFixtures.appendingPathComponent("\(name).json")
    return try #require(JSONCodec.decode(Data(contentsOf: url)).objectValue)
}

private func contractCases(_ path: String...) throws -> [JSONObject] {
    var value = try JSONValue.object(fixtureObject(named: "contracts"))
    for component in path {
        value = try #require(value.objectValue?[component])
    }
    return try #require(value.arrayValue).map { try #require($0.objectValue) }
}

private func taskPrivacy(_ value: JSONValue) throws -> Privacy {
    guard case let .string(text) = value, let privacy = exactCase(text, of: Privacy.self) else {
        throw CamlockError(.invalidTask)
    }
    return privacy
}

private func expectCamlockError(_ code: ErrorCode, _ body: () throws -> some Any) {
    #expect(throws: CamlockError(code)) {
        _ = try body()
    }
}

private struct Verdict: Decodable, Equatable {
    let label: String
    let score: Int
}

struct ContractFixtureTests {
    @Test func validSettingsRoundTripThroughMappingAndCodable() throws {
        for item in try contractCases("settings", "valid") {
            let mapping = try #require(item["mapping"]?.objectValue)
            let settings = try ConnectionSettings.fromMapping(mapping)
            let expected = try Dictionary(uniqueKeysWithValues: mapping.map { try (
                $0.key,
                #require($0.value.stringValue),
            ) })
            #expect(settings.toMapping() == expected)
            let decoded = try JSONDecoder().decode(ConnectionSettings.self, from: JSONCodec.encodeObject(mapping))
            #expect(decoded == settings)
            let encoded = try JSONEncoder().encode(settings)
            #expect(try JSONDecoder().decode([String: String].self, from: encoded) == expected)
        }
    }

    @Test func invalidSettingsAreRejectedByMappingAndCodable() throws {
        for item in try contractCases("settings", "invalid") {
            let mapping = try #require(item["mapping"]?.objectValue)
            let code = try #require(item["error"]?.stringValue.flatMap(ErrorCode.init(rawValue:)))
            expectCamlockError(code) { try ConnectionSettings.fromMapping(mapping) }
            let data = try JSONCodec.encodeObject(mapping)
            expectCamlockError(code) { try JSONDecoder().decode(ConnectionSettings.self, from: data) }
        }
    }

    @Test func settingsRejectNearMissesAndDuplicates() {
        let duplicate = JSONObject(
            dictionaryLiteral: ("provider", "openrouter"), ("credential_source", "app_key"), ("provider", "openrouter"),
        )
        #expect(duplicate.hasDuplicateKeys)
        expectCamlockError(.invalidSettings) { try ConnectionSettings.fromMapping(duplicate) }
        expectCamlockError(.invalidSettings) {
            try ConnectionSettings.fromMapping(["provider": "OpenRouter", "credential_source": "app_key"])
        }
        expectCamlockError(.invalidSettings) {
            try ConnectionSettings.fromMapping(["provider": "openrouter", "credential_source": "environment\u{0301}"])
        }
        for text in [#"[]"#, #""openrouter""#, #"{"provider":"openrouter","credential_source":1}"#] {
            expectCamlockError(.invalidSettings) {
                try JSONDecoder().decode(ConnectionSettings.self, from: Data(text.utf8))
            }
        }
    }

    @Test func taskPrivacyFixtures() throws {
        for item in try contractCases("task_privacy", "valid") {
            let expected = try #require(item["expected"]?.stringValue.flatMap(Privacy.init(rawValue:)))
            let task = if let raw = item["privacy"] {
                try ModelTask(name: "task", model: .level(.small), privacy: taskPrivacy(raw))
            } else {
                try ModelTask(name: "task", model: .level(.small))
            }
            #expect(task.privacy == expected)
        }
        for item in try contractCases("task_privacy", "invalid") {
            let raw = try #require(item["privacy"])
            let code = try #require(item["error"]?.stringValue.flatMap(ErrorCode.init(rawValue:)))
            expectCamlockError(code) { try taskPrivacy(raw) }
        }
    }

    @Test func levelAndPinnedModelFixtures() throws {
        for item in try contractCases("level_models") {
            let provider = try #require(item["provider"]?.stringValue.flatMap(Provider.init(rawValue:)))
            let level = try #require(item["level"]?.stringValue.flatMap(ModelLevel.init(rawValue:)))
            let task = try ModelTask(name: "sized", model: .level(level))
            #expect(try task.resolveModel(for: provider) == item["expected"]?.stringValue)
        }
        for item in try contractCases("pinned_models") {
            let provider = try #require(item["provider"]?.stringValue.flatMap(Provider.init(rawValue:)))
            let models = try #require(item["models"]?.objectValue)
            let map = try Dictionary(uniqueKeysWithValues: models.map {
                try (#require(Provider(rawValue: $0.key)), #require($0.value.stringValue))
            })
            let task = try ModelTask(name: #require(item["name"]?.stringValue), model: .models(map))
            #expect(try task.resolveModel(for: provider) == item["expected"]?.stringValue)
        }
    }

    @Test func modelTaskValidation() throws {
        for name in ["", " ", "\t\n", "\u{1C}\u{1F}", "\u{3000}", "\u{85}\u{A0}"] {
            expectCamlockError(.invalidTask) { try ModelTask(name: name, model: .level(.small)) }
        }
        expectCamlockError(.invalidTask) { try ModelTask(name: "task", model: .models([:])) }
        for model in ["", "  ", "\u{2028}", "small", "standard", "large"] {
            expectCamlockError(.invalidTask) { try ModelTask(name: "task", model: .models([.openrouter: model])) }
            expectCamlockError(.invalidTask) { try ModelTask(name: "task", model: .models([.vercel: model])) }
            expectCamlockError(.invalidTask) { try ModelTask(name: "task", model: .models([.requesty: model])) }
        }
        let pinned = try ModelTask(name: "task", model: .models([.openrouter: "Small"]), privacy: .zdr)
        #expect(try pinned.resolveModel(for: .openrouter) == "Small")
        expectCamlockError(.invalidTask) { try pinned.resolveModel(for: .vercel) }
        expectCamlockError(.invalidTask) { try pinned.resolveModel(for: .requesty) }
        #expect(pinned.privacy == .zdr)
        let composed = try ModelTask(name: "caf\u{E9}", model: .level(.large))
        let decomposed = try ModelTask(name: "cafe\u{301}", model: .level(.large))
        #expect(composed != decomposed)
        #expect(try buildTaskRegistry([composed, decomposed]).count == 2)
        expectCamlockError(.invalidTask) { try buildTaskRegistry([composed, composed]) }
    }

    @Test func completionDecodeRedactsFailures() throws {
        let parsed: JSONObject = ["label": "positive", "score": 7]
        let completion = Completion(provider: .openrouter, model: "example/model", text: "{}", parsed: parsed)
        #expect(try completion.decode(Verdict.self) == Verdict(label: "positive", score: 7))
        let secret = "synthetic-secret-output"
        let mismatched = Completion(
            provider: .openrouter, model: "example/model", text: secret, parsed: ["label": .string(secret)],
        )
        let unparsed = Completion(provider: .openrouter, model: "example/model", text: secret, parsed: nil)
        for candidate in [mismatched, unparsed] {
            do {
                _ = try candidate.decode(Verdict.self)
                Issue.record("decode should fail")
            } catch let error as CamlockError {
                #expect(error.code == .invalidStructuredOutput)
                #expect(!String(describing: error).contains(secret))
                #expect(error.localizedDescription == ErrorCode.invalidStructuredOutput.message)
            }
        }
    }

    @Test func choiceKeepsOptionOrderAndExactLookup() {
        let probabilities = [
            OptionProbability(option: "caf\u{E9}", probability: 0.25),
            OptionProbability(option: "cafe\u{301}", probability: 0.75),
        ]
        let choice = Choice(provider: .openrouter, model: "m", winner: "cafe\u{301}", probabilities: probabilities)
        #expect(choice.probabilities.map(\.option) == ["caf\u{E9}", "cafe\u{301}"])
        #expect(choice.probability(for: "caf\u{E9}") == 0.25)
        #expect(choice.probability(for: "cafe\u{301}") == 0.75)
        #expect(choice.probability(for: "cafe") == nil)
    }

    @Test func batchStatusTerminality() {
        let terminal = Set(BatchStatus.allCases.filter(\.isTerminal))
        #expect(terminal == [.completed, .failed, .expired, .cancelled])
        #expect(BatchStatus.inProgress.rawValue == "in_progress")
    }

    @Test func inMemoryKeyStoreIsThreadSafe() throws {
        let store = InMemoryKeyStore([.openrouter: "initial"])
        #expect(try store.getKey(for: .openrouter) == "initial")
        DispatchQueue.concurrentPerform(iterations: 200) { iteration in
            try? store.setKey("key-\(iteration)", for: .openrouter)
            _ = try? store.getKey(for: .openrouter)
        }
        let final = try #require(try store.getKey(for: .openrouter))
        #expect(final.hasPrefix("key-"))
        #expect(try InMemoryKeyStore().getKey(for: .openrouter) == nil)
    }

    @Test func errorCodesHaveFixedSafeMessages() {
        #expect(ErrorCode.allCases.count == 25)
        #expect(Set(ErrorCode.allCases.map(\.rawValue)).count == 25)
        for code in ErrorCode.allCases {
            let error = CamlockError(code, statusCode: 500, retryAfter: 1.5)
            #expect(!error.message.isEmpty)
            #expect(error.description == error.message)
            #expect(error.errorDescription == error.message)
            #expect(!error.message.contains("sk-or"))
        }
        #expect(
            CamlockError(.missingKey).message
                == "Set the selected provider's API key variable or configure a dedicated app key.",
        )
        #expect(CamlockError(.managementKey).message == "Use a regular OpenRouter API key for this operation.")
        #expect(CamlockError(.invalidTask).message == """
        Use a registered task with a unique nonblank name and a model policy this request supports.
        """)
    }

    @Test func providerCatalog() {
        let info = providers()
        #expect(info.map(\.provider) == [.openrouter, .vercel, .requesty])
        #expect(info.map(\.label) == ["OpenRouter", "Vercel AI Gateway", "Requesty"])
        #expect(info.map(\.envVar) == ["OPENROUTER_API_KEY", "AI_GATEWAY_API_KEY", "REQUESTY_API_KEY"])
        #expect(info.map(\.apiKeyURL) == [
            "https://openrouter.ai/settings/keys",
            "https://vercel.com/d?to=%2F%5Bteam%5D%2F%7E%2Fai%2Fapi-keys",
            "https://app.requesty.ai/api-keys",
        ])
        #expect(info[2].instructions == "Create an inference API key on your Requesty API Keys page.")
    }
}
