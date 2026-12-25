import Foundation
import os

public enum Provider: String, Sendable, Hashable, CaseIterable, Codable {
    case openrouter
    case vercel
    case requesty
}

public enum CredentialSource: String, Sendable, Hashable, CaseIterable, Codable {
    case appKey = "app_key"
    case environment
}

public struct ConnectionSettings: Sendable, Hashable, Codable {
    public let provider: Provider
    public let credentialSource: CredentialSource

    private enum CodingKeys: String, CodingKey {
        case provider
        case credentialSource = "credential_source"
    }

    private struct FieldKey: CodingKey {
        let stringValue: String
        let intValue: Int? = nil

        init(stringValue: String) {
            self.stringValue = stringValue
        }

        init?(intValue _: Int) {
            nil
        }
    }

    public init(provider: Provider, credentialSource: CredentialSource) {
        self.provider = provider
        self.credentialSource = credentialSource
    }

    public init(from decoder: any Decoder) throws {
        do {
            let container = try decoder.container(keyedBy: FieldKey.self)
            let names = Set(container.allKeys.map { ExactString($0.stringValue) })
            guard container.allKeys.count == 2, names == Self.fieldNames else {
                throw CamlockError(.invalidSettings)
            }
            let provider = try container.decode(String.self, forKey: FieldKey(stringValue: "provider"))
            let source = try container.decode(String.self, forKey: FieldKey(stringValue: "credential_source"))
            self = try Self(providerName: provider, sourceName: source)
        } catch {
            throw CamlockError(.invalidSettings)
        }
    }

    private init(providerName: String, sourceName: String) throws {
        guard let provider = exactCase(providerName, of: Provider.self),
              let source = exactCase(sourceName, of: CredentialSource.self)
        else {
            throw CamlockError(.invalidSettings)
        }
        self.init(provider: provider, credentialSource: source)
    }

    private static let fieldNames: Set<ExactString> = [ExactString("provider"), ExactString("credential_source")]

    public static func fromMapping(_ values: JSONObject) throws -> ConnectionSettings {
        guard !values.hasDuplicateKeys, values.count == 2,
              case let .string(provider)? = values["provider"],
              case let .string(source)? = values["credential_source"]
        else {
            throw CamlockError(.invalidSettings)
        }
        return try Self(providerName: provider, sourceName: source)
    }

    public func toMapping() -> [String: String] {
        ["provider": provider.rawValue, "credential_source": credentialSource.rawValue]
    }
}

public struct ProviderInfo: Sendable, Hashable {
    public let provider: Provider
    public let label: String
    public let apiKeyURL: String
    public let envVar: String
    public let instructions: String
}

private let providerCatalog = [
    ProviderInfo(
        provider: .openrouter,
        label: "OpenRouter",
        apiKeyURL: "https://openrouter.ai/settings/keys",
        envVar: "OPENROUTER_API_KEY",
        instructions: "Create a regular API key on your OpenRouter API Keys page.",
    ),
    ProviderInfo(
        provider: .vercel,
        label: "Vercel AI Gateway",
        apiKeyURL: "https://vercel.com/d?to=%2F%5Bteam%5D%2F%7E%2Fai%2Fapi-keys",
        envVar: "AI_GATEWAY_API_KEY",
        instructions: "Create an API key on your Vercel AI Gateway API Keys page.",
    ),
    ProviderInfo(
        provider: .requesty,
        label: "Requesty",
        apiKeyURL: "https://app.requesty.ai/api-keys",
        envVar: "REQUESTY_API_KEY",
        instructions: "Create an inference API key on your Requesty API Keys page.",
    ),
]

public func providers() -> [ProviderInfo] {
    providerCatalog
}

public enum ModelLevel: String, Sendable, Hashable, CaseIterable {
    case small
    case standard
    case large
}

func defaultModel(for provider: Provider, level: ModelLevel) -> String {
    switch (provider, level) {
    case (.openrouter, .small), (.vercel, .small), (.requesty, .small): "openai/gpt-5.6-luna"
    case (.openrouter, .standard), (.vercel, .standard), (.requesty, .standard): "openai/gpt-5.6-terra"
    case (.openrouter, .large), (.vercel, .large), (.requesty, .large): "openai/gpt-5.6-sol"
    }
}

public enum Privacy: String, Sendable, Hashable, CaseIterable {
    case standard
    case noTraining = "no_training"
    case zdr
}

public enum ModelPolicy: Sendable, Hashable {
    case level(ModelLevel)
    case models([Provider: String])

    public static func == (left: Self, right: Self) -> Bool {
        switch (left, right) {
        case let (.level(left), .level(right)):
            left == right
        case let (.models(left), .models(right)):
            left.count == right.count && left.allSatisfy { provider, model in
                right[provider].map { exactEqual($0, model) } ?? false
            }
        default:
            false
        }
    }

    public func hash(into hasher: inout Hasher) {
        switch self {
        case let .level(level):
            hasher.combine(0 as UInt8)
            hasher.combine(level)
        case let .models(models):
            hasher.combine(1 as UInt8)
            for provider in Provider.allCases {
                hasher.combine(models[provider].map(ExactString.init))
            }
        }
    }
}

public struct ModelTask: Sendable, Hashable {
    public let name: String
    public let model: ModelPolicy
    public let privacy: Privacy

    public init(name: String, model: ModelPolicy, privacy: Privacy = .standard) throws {
        guard !isBlank(name) else {
            throw CamlockError(.invalidTask)
        }
        if case let .models(models) = model {
            guard !models.isEmpty, models.values.allSatisfy(Self.isPinnedModelID) else {
                throw CamlockError(.invalidTask)
            }
        }
        self.name = name
        self.model = model
        self.privacy = privacy
    }

    public func resolveModel(for provider: Provider) throws -> String {
        switch model {
        case let .level(level):
            return defaultModel(for: provider, level: level)
        case let .models(models):
            guard let model = models[provider] else {
                throw CamlockError(.invalidTask)
            }
            return model
        }
    }

    public static func == (left: Self, right: Self) -> Bool {
        exactEqual(left.name, right.name) && left.model == right.model && left.privacy == right.privacy
    }

    public func hash(into hasher: inout Hasher) {
        hasher.combine(ExactString(name))
        hasher.combine(model)
        hasher.combine(privacy)
    }

    private static func isPinnedModelID(_ model: String) -> Bool {
        !isBlank(model) && exactCase(model, of: ModelLevel.self) == nil
    }
}

func buildTaskRegistry(_ tasks: [ModelTask]) throws -> [ExactString: ModelTask] {
    var registry: [ExactString: ModelTask] = [:]
    for task in tasks {
        guard registry.updateValue(task, forKey: ExactString(task.name)) == nil else {
            throw CamlockError(.invalidTask)
        }
    }
    return registry
}

public enum ReasoningEffort: String, Sendable, Hashable, CaseIterable {
    case none
    case minimal
    case low
    case medium
    case high
    case xhigh
    case max
}

public enum RequestKind: String, Sendable, Hashable, CaseIterable {
    case completion
    case decision
    case embedding
    case rerank
}

public enum MessageRole: String, Sendable, Hashable, CaseIterable {
    case system
    case user
    case assistant
}

public struct Message: Sendable, Hashable {
    public let role: MessageRole
    public let content: String

    public init(role: MessageRole, content: String) {
        self.role = role
        self.content = content
    }
}

public struct ChoiceOption: Sendable, Hashable {
    public let name: String
    public let description: String

    public init(name: String, description: String) {
        self.name = name
        self.description = description
    }
}

public struct OptionProbability: Sendable, Hashable {
    public let option: String
    public let probability: Double

    public init(option: String, probability: Double) {
        self.option = option
        self.probability = probability
    }
}

public struct Usage: Sendable, Hashable {
    public let promptTokens: Int?
    public let completionTokens: Int?
    public let reasoningTokens: Int?
    public let cost: Double?

    public init(promptTokens: Int?, completionTokens: Int?, reasoningTokens: Int?, cost: Double?) {
        self.promptTokens = promptTokens
        self.completionTokens = completionTokens
        self.reasoningTokens = reasoningTokens
        self.cost = cost
    }
}

public struct Completion: Sendable, Hashable {
    public let provider: Provider
    public let model: String
    public let text: String
    public let parsed: JSONObject?
    public let usage: Usage?

    public init(provider: Provider, model: String, text: String, parsed: JSONObject?, usage: Usage? = nil) {
        self.provider = provider
        self.model = model
        self.text = text
        self.parsed = parsed
        self.usage = usage
    }

    public func decode<T: Decodable>(_ type: T.Type, using decoder: JSONDecoder = JSONDecoder()) throws -> T {
        guard let parsed, let data = try? JSONCodec.encodeObject(parsed) else {
            throw CamlockError(.invalidStructuredOutput)
        }
        do {
            return try decoder.decode(type, from: data)
        } catch is DecodingError {
            throw CamlockError(.invalidStructuredOutput)
        }
    }
}

public struct Decision: Sendable, Hashable {
    public let provider: Provider
    public let model: String
    public let answers: [String: Double]
    public let usage: Usage?

    public init(provider: Provider, model: String, answers: [String: Double], usage: Usage? = nil) {
        self.provider = provider
        self.model = model
        self.answers = answers
        self.usage = usage
    }
}

public struct Choice: Sendable, Hashable {
    public let provider: Provider
    public let model: String
    public let winner: String
    public let probabilities: [OptionProbability]
    public let usage: Usage?

    public init(
        provider: Provider, model: String, winner: String, probabilities: [OptionProbability], usage: Usage? = nil,
    ) {
        self.provider = provider
        self.model = model
        self.winner = winner
        self.probabilities = probabilities
        self.usage = usage
    }

    public func probability(for option: String) -> Double? {
        probabilities.first { exactEqual($0.option, option) }?.probability
    }
}

public struct Embeddings: Sendable, Hashable {
    public let provider: Provider
    public let model: String
    public let vectors: [[Double]]
    public let dimensions: Int
    public let usage: Usage?

    public init(provider: Provider, model: String, vectors: [[Double]], dimensions: Int, usage: Usage? = nil) {
        self.provider = provider
        self.model = model
        self.vectors = vectors
        self.dimensions = dimensions
        self.usage = usage
    }
}

public struct RankedDocument: Sendable, Hashable {
    public let index: Int
    public let relevanceScore: Double

    public init(index: Int, relevanceScore: Double) {
        self.index = index
        self.relevanceScore = relevanceScore
    }
}

public struct Ranking: Sendable, Hashable {
    public let provider: Provider
    public let model: String
    public let results: [RankedDocument]
    public let usage: Usage?

    public init(provider: Provider, model: String, results: [RankedDocument], usage: Usage? = nil) {
        self.provider = provider
        self.model = model
        self.results = results
        self.usage = usage
    }
}

public enum BatchStatus: String, Sendable, Hashable, CaseIterable {
    case pending
    case inProgress = "in_progress"
    case cancelling
    case completed
    case failed
    case expired
    case cancelled

    public var isTerminal: Bool {
        switch self {
        case .completed, .failed, .expired, .cancelled: true
        case .pending, .inProgress, .cancelling: false
        }
    }
}

public struct BatchRequest: Sendable, Hashable {
    public let id: String
    public let messages: [Message]
    public let reasoningEffort: ReasoningEffort?
    public let maxOutputTokens: Int?

    public init(id: String, messages: [Message], reasoningEffort: ReasoningEffort? = nil, maxOutputTokens: Int? = nil) {
        self.id = id
        self.messages = messages
        self.reasoningEffort = reasoningEffort
        self.maxOutputTokens = maxOutputTokens
    }
}

public struct BatchCounts: Sendable, Hashable {
    public let total: Int
    public let completed: Int
    public let failed: Int

    public init(total: Int, completed: Int, failed: Int) {
        self.total = total
        self.completed = completed
        self.failed = failed
    }
}

public struct BatchJob: Sendable, Hashable {
    public let provider: Provider
    public let id: String
    public let status: BatchStatus
    public let model: String?
    public let counts: BatchCounts?
    public let createdAt: Int?
    public let expiresAt: Int?
    public let finalizedAt: Int?
    public let usage: Usage?

    public init(
        provider: Provider, id: String, status: BatchStatus, model: String?,
        counts: BatchCounts?, createdAt: Int?, expiresAt: Int?, finalizedAt: Int?, usage: Usage? = nil,
    ) {
        self.provider = provider
        self.id = id
        self.status = status
        self.model = model
        self.counts = counts
        self.createdAt = createdAt
        self.expiresAt = expiresAt
        self.finalizedAt = finalizedAt
        self.usage = usage
    }
}

public struct BatchResult: Sendable, Hashable {
    public let id: String
    public let completion: Completion?
    public let error: ErrorCode?
    public let statusCode: Int?

    public init(id: String, completion: Completion?, error: ErrorCode?, statusCode: Int? = nil) {
        self.id = id
        self.completion = completion
        self.error = error
        self.statusCode = statusCode
    }
}

public struct BatchResultsPage: Sendable, Hashable {
    public let provider: Provider
    public let batchID: String
    public let results: [BatchResult]
    public let hasMore: Bool
    public let nextCursor: String?

    public init(provider: Provider, batchID: String, results: [BatchResult], hasMore: Bool, nextCursor: String?) {
        self.provider = provider
        self.batchID = batchID
        self.results = results
        self.hasMore = hasMore
        self.nextCursor = nextCursor
    }
}

public struct ConnectionStatus: Sendable, Hashable {
    public let settings: ConnectionSettings?
    public let keyAvailable: Bool

    public init(settings: ConnectionSettings?, keyAvailable: Bool) {
        self.settings = settings
        self.keyAvailable = keyAvailable
    }
}

public struct KeyLimitStatus: Sendable, Hashable {
    public let provider: Provider
    public let limit: Double?
    public let remaining: Double?
    public let limitReset: String?
    public let usage: Double?
    public let expiresAt: String?

    public init(
        provider: Provider, limit: Double?, remaining: Double?, limitReset: String?, usage: Double?, expiresAt: String?,
    ) {
        self.provider = provider
        self.limit = limit
        self.remaining = remaining
        self.limitReset = limitReset
        self.usage = usage
        self.expiresAt = expiresAt
    }
}

public struct AccountCreditsStatus: Sendable, Hashable {
    public let provider: Provider
    public let balance: Double?
    public let totalUsed: Double?

    public init(provider: Provider, balance: Double?, totalUsed: Double?) {
        self.provider = provider
        self.balance = balance
        self.totalUsed = totalUsed
    }
}

public enum KeyStatus: Sendable, Hashable {
    case keyLimit(KeyLimitStatus)
    case accountCredits(AccountCreditsStatus)

    public var provider: Provider {
        switch self {
        case let .keyLimit(status): status.provider
        case let .accountCredits(status): status.provider
        }
    }
}

public struct ModelPricing: Sendable, Hashable {
    public let prompt: Decimal?
    public let completion: Decimal?
    public let request: Decimal?
    public let inputCacheRead: Decimal?
    public let inputCacheWrite: Decimal?

    public init(
        prompt: Decimal?, completion: Decimal?, request: Decimal?, inputCacheRead: Decimal?, inputCacheWrite: Decimal?,
    ) {
        self.prompt = prompt
        self.completion = completion
        self.request = request
        self.inputCacheRead = inputCacheRead
        self.inputCacheWrite = inputCacheWrite
    }
}

public struct ModelInfo: Sendable, Hashable {
    public let provider: Provider
    public let model: String
    public let name: String?
    public let contextLength: Int?
    public let pricing: ModelPricing
    public let requestKinds: Set<RequestKind>
    public let structuredOutput: Bool
    public let zdrAvailable: Bool

    public init(
        provider: Provider, model: String, name: String?, contextLength: Int?,
        pricing: ModelPricing, requestKinds: Set<RequestKind>, structuredOutput: Bool, zdrAvailable: Bool,
    ) {
        self.provider = provider
        self.model = model
        self.name = name
        self.contextLength = contextLength
        self.pricing = pricing
        self.requestKinds = requestKinds
        self.structuredOutput = structuredOutput
        self.zdrAvailable = zdrAvailable
    }
}

public protocol KeyStore: Sendable {
    func getKey(for provider: Provider) throws -> String?
    func setKey(_ key: String, for provider: Provider) throws
}

public final class InMemoryKeyStore: KeyStore, Sendable {
    private let keys: OSAllocatedUnfairLock<[Provider: String]>

    public init(_ initial: [Provider: String] = [:]) {
        keys = OSAllocatedUnfairLock(initialState: initial)
    }

    public func getKey(for provider: Provider) throws -> String? {
        keys.withLock { $0[provider] }
    }

    public func setKey(_ key: String, for provider: Provider) throws {
        keys.withLock { $0[provider] = key }
    }
}
