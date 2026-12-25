import Foundation

public struct Client: Sendable {
    private static let envVars = Dictionary(uniqueKeysWithValues: providers().map { ($0.provider, $0.envVar) })

    let tasks: [ExactString: ModelTask]
    let keyStore: (any KeyStore)?
    let environment: @Sendable (String) -> String?
    let limits: ValidationLimits
    let openRouter: OpenRouter
    let vercel: Vercel
    let requesty: Requesty

    public init(
        tasks: [ModelTask] = [],
        keyStore: (any KeyStore)? = nil,
        environment: (@Sendable (String) -> String?)? = nil,
        transport: (any HTTPTransport)? = nil,
    ) throws {
        try self.init(
            tasks: tasks, keyStore: keyStore, environment: environment, transport: transport, limits: .standard,
        )
    }

    public init(
        tasks: [ModelTask] = [],
        keyStore: (any KeyStore)? = nil,
        environment: [String: String],
        transport: (any HTTPTransport)? = nil,
    ) throws {
        try self.init(tasks: tasks, keyStore: keyStore, environment: { environment[$0] }, transport: transport)
    }

    init(
        tasks: [ModelTask], keyStore: (any KeyStore)?, environment: (@Sendable (String) -> String?)?,
        transport: (any HTTPTransport)?, limits: ValidationLimits,
    ) throws {
        let resolvedTransport = transport ?? URLSessionTransport()
        self.tasks = try buildTaskRegistry(tasks)
        self.keyStore = keyStore
        self.environment = environment ?? { getenv($0).map { String(cString: $0) } }
        self.limits = limits
        openRouter = OpenRouter(transport: resolvedTransport, limits: limits)
        vercel = Vercel(transport: resolvedTransport, limits: limits)
        requesty = Requesty(transport: resolvedTransport, limits: limits)
    }

    public var canSaveKeys: Bool {
        keyStore != nil
    }

    public func status(for settings: ConnectionSettings?) throws -> ConnectionStatus {
        guard let settings else {
            return ConnectionStatus(settings: nil, keyAvailable: false)
        }
        let key = try selectedKey(settings)
        return ConnectionStatus(settings: settings, keyAvailable: key.map { !isBlank($0) } ?? false)
    }

    public func testConnection(_ settings: ConnectionSettings, apiKey: String? = nil) async throws {
        if apiKey != nil, settings.credentialSource != .appKey {
            throw CamlockError(.invalidRequest)
        }
        let key = try await requireKey(apiKey == nil ? loadKey(settings) : apiKey)
        try await verifyKey(key, for: settings.provider)
    }

    public func keyStatus(_ settings: ConnectionSettings) async throws -> KeyStatus {
        try requireOperation(.keyStatus, for: settings.provider)
        let key = try await requireKey(loadKey(settings))
        return switch settings.provider {
        case .openrouter: try await openRouter.keyStatus(key)
        case .vercel: try await vercel.keyStatus(key)
        case .requesty: throw CamlockError(.invalidRequest)
        }
    }

    public func configure(_ settings: ConnectionSettings, apiKey: String? = nil) async throws -> ConnectionSettings {
        switch settings.credentialSource {
        case .environment:
            try await testConnection(settings, apiKey: apiKey)
            return settings
        case .appKey:
            let store = try requireStore()
            let key = try requireKey(apiKey)
            try await verifyKey(key, for: settings.provider)
            do {
                try await offCooperativePool { try store.setKey(key, for: settings.provider) }
            } catch {
                throw CamlockError(.storeUnavailable)
            }
            return settings
        }
    }

    public func modelInfo(provider: Provider, task: String, timeout: TimeInterval = 10) async throws -> ModelInfo {
        let registered = try requireTask(task)
        try validateTimeout(timeout)
        let model = try registered.resolveModel(for: provider)
        return switch provider {
        case .openrouter: try await openRouter.modelInfo(model: model, timeout: timeout, privacy: registered.privacy)
        case .vercel: try await vercel.modelInfo(model: model, timeout: timeout, privacy: registered.privacy)
        case .requesty: try await requesty.modelInfo(model: model, timeout: timeout, privacy: registered.privacy)
        }
    }

    public func listModels(
        provider: Provider, kind: RequestKind, privacy: Privacy = .standard, timeout: TimeInterval = 30,
    ) async throws -> [ModelInfo] {
        try validateTimeout(timeout)
        return switch provider {
        case .openrouter: try await openRouter.listModels(kind: kind, privacy: privacy, timeout: timeout)
        case .vercel: try await vercel.listModels(kind: kind, privacy: privacy, timeout: timeout)
        case .requesty: try await requesty.listModels(kind: kind, privacy: privacy, timeout: timeout)
        }
    }

    public func complete(
        _ settings: ConnectionSettings, task: String, messages: [Message],
        schema: JSONObject? = nil, timeout: TimeInterval = 60,
        reasoningEffort: ReasoningEffort? = nil, maxOutputTokens: Int? = nil,
    ) async throws -> Completion {
        let registered = try requireTask(task)
        try validateTimeout(timeout)
        let maxTokens = try positiveInt(maxOutputTokens)
        let model = try registered.resolveModel(for: settings.provider)
        try requireRequestPrivacy(registered.privacy, for: settings.provider)
        guard !messages.isEmpty else {
            throw CamlockError(.invalidRequest)
        }
        var prepared: PreparedSchema?
        if let schema {
            prepared = try await prepareSchema(schema, limits: limits)
        }
        let key = try await requireKey(loadKey(settings))
        let call = ProviderCall(apiKey: key, model: model, timeout: timeout, privacy: registered.privacy)
        return switch settings.provider {
        case .openrouter:
            try await openRouter.complete(
                call, messages: messages, schema: prepared, reasoningEffort: reasoningEffort, maxTokens: maxTokens,
            )
        case .vercel:
            try await vercel.complete(
                call, messages: messages, schema: prepared, reasoningEffort: reasoningEffort, maxTokens: maxTokens,
            )
        case .requesty:
            try await requesty.complete(
                call, messages: messages, schema: prepared, reasoningEffort: reasoningEffort, maxTokens: maxTokens,
            )
        }
    }

    public func decide(
        _ settings: ConnectionSettings, task: String, state: String,
        questions: [String: String], timeout: TimeInterval = 10,
    ) async throws -> Decision {
        try requireOperation(.decide, for: settings.provider)
        let registered = try requireTask(task, allowSize: false)
        let model = try registered.resolveModel(for: settings.provider)
        try validateTimeout(timeout)
        guard !questions.isEmpty, questions.allSatisfy({ isQuestionKey($0.key) && !isBlank($0.value) }) else {
            throw CamlockError(.invalidRequest)
        }
        let ordered = questions
            .sorted { $0.key.utf8.lexicographicallyPrecedes($1.key.utf8) }
            .map { (name: $0.key, instructions: $0.value) }
        let key = try await requireKey(loadKey(settings))
        return try await openRouter.decide(
            ProviderCall(apiKey: key, model: model, timeout: timeout, privacy: registered.privacy),
            state: state, questions: ordered,
        )
    }

    public func choose(
        _ settings: ConnectionSettings, task: String, state: String,
        instructions: String, options: [ChoiceOption], timeout: TimeInterval = 10,
    ) async throws -> Choice {
        try requireOperation(.choose, for: settings.provider)
        let registered = try requireTask(task, allowSize: false)
        let model = try registered.resolveModel(for: settings.provider)
        try validateTimeout(timeout)
        try requireNonblank(instructions)
        guard options.count >= 2,
              options.allSatisfy({ !isBlank($0.name) && !isBlank($0.description) }),
              Set(options.map { ExactString($0.name) }).count == options.count
        else {
            throw CamlockError(.invalidRequest)
        }
        let key = try await requireKey(loadKey(settings))
        return try await openRouter.choose(
            ProviderCall(apiKey: key, model: model, timeout: timeout, privacy: registered.privacy),
            state: state, instructions: instructions, options: options,
        )
    }

    public func embed(
        _ settings: ConnectionSettings, task: String, texts: [String],
        dimensions: Int? = nil, inputType: String? = nil, timeout: TimeInterval = 60,
    ) async throws -> Embeddings {
        let registered = try requireTask(task, allowSize: false)
        let model = try registered.resolveModel(for: settings.provider)
        try requireRequestPrivacy(registered.privacy, for: settings.provider)
        try validateTimeout(timeout)
        try requireTexts(texts)
        if let dimensions, !(1 ... 65536).contains(dimensions) {
            throw CamlockError(.invalidRequest)
        }
        if let inputType {
            try requireNonblank(inputType)
        }
        let key = try await requireKey(loadKey(settings))
        let call = ProviderCall(apiKey: key, model: model, timeout: timeout, privacy: registered.privacy)
        return switch settings.provider {
        case .openrouter: try await openRouter.embed(call, texts: texts, dimensions: dimensions, inputType: inputType)
        case .vercel: try await vercel.embed(call, texts: texts, dimensions: dimensions, inputType: inputType)
        case .requesty: try await requesty.embed(call, texts: texts, dimensions: dimensions, inputType: inputType)
        }
    }

    public func rerank(
        _ settings: ConnectionSettings, task: String, query: String,
        documents: [String], topN: Int? = nil, timeout: TimeInterval = 30,
    ) async throws -> Ranking {
        try requireOperation(.rerank, for: settings.provider)
        let registered = try requireTask(task, allowSize: false)
        let model = try registered.resolveModel(for: settings.provider)
        try validateTimeout(timeout)
        try requireNonblank(query)
        try requireTexts(documents)
        let limit = try positiveInt(topN)
        let key = try await requireKey(loadKey(settings))
        let call = ProviderCall(apiKey: key, model: model, timeout: timeout, privacy: registered.privacy)
        return switch settings.provider {
        case .openrouter: try await openRouter.rerank(call, query: query, documents: documents, topN: limit)
        case .vercel: try await vercel.rerank(call, query: query, documents: documents, topN: limit)
        case .requesty: throw CamlockError(.invalidRequest)
        }
    }

    public func submitBatch(
        _ settings: ConnectionSettings, task: String, requests: [BatchRequest],
        schema: JSONObject? = nil, reasoningEffort: ReasoningEffort? = nil,
        maxOutputTokens: Int? = nil, timeout: TimeInterval = 60,
    ) async throws -> BatchJob {
        try requireOperation(.submitBatch, for: settings.provider)
        let registered = try requireTask(task)
        try validateTimeout(timeout)
        let maxTokens = try positiveInt(maxOutputTokens)
        let model = try registered.resolveModel(for: settings.provider)
        try validateBatchPrivacy(registered.privacy)
        let items = try batchItems(requests, reasoningEffort: reasoningEffort, maxTokens: maxTokens)
        var prepared: PreparedSchema?
        if let schema {
            prepared = try await prepareSchema(schema, limits: limits)
        }
        let key = try await requireKey(loadKey(settings))
        return try await openRouter.submitBatch(
            ProviderCall(apiKey: key, model: model, timeout: timeout, privacy: registered.privacy),
            items: items, schema: prepared,
        )
    }

    public func batchStatus(
        _ settings: ConnectionSettings, batchID: String, timeout: TimeInterval = 10,
    ) async throws -> BatchJob {
        try requireOperation(.batchStatus, for: settings.provider)
        let (key, validated) = try await batchCall(settings, batchID: batchID, timeout: timeout)
        return try await openRouter.batchStatus(apiKey: key, batchID: validated, timeout: timeout)
    }

    public func batchResults(
        _ settings: ConnectionSettings, batchID: String, schema: JSONObject? = nil,
        cursor: String? = nil, limit: Int? = nil, timeout: TimeInterval = 60,
    ) async throws -> BatchResultsPage {
        try requireOperation(.batchResults, for: settings.provider)
        let validated = try validateBatchID(batchID)
        try validateTimeout(timeout)
        if let cursor {
            try requireNonblank(cursor)
        }
        if let limit, !(1 ... 1000).contains(limit) {
            throw CamlockError(.invalidRequest)
        }
        var prepared: PreparedSchema?
        if let schema {
            prepared = try await prepareSchema(schema, limits: limits)
        }
        let key = try await requireKey(loadKey(settings))
        return try await openRouter.batchResults(
            apiKey: key, batchID: validated, schema: prepared, timeout: timeout, page: (cursor, limit),
        )
    }

    public func cancelBatch(
        _ settings: ConnectionSettings, batchID: String, timeout: TimeInterval = 10,
    ) async throws -> BatchJob {
        try requireOperation(.cancelBatch, for: settings.provider)
        let (key, validated) = try await batchCall(settings, batchID: batchID, timeout: timeout)
        return try await openRouter.cancelBatch(apiKey: key, batchID: validated, timeout: timeout)
    }

    public func deleteBatch(_ settings: ConnectionSettings, batchID: String, timeout: TimeInterval = 10) async throws {
        try requireOperation(.deleteBatch, for: settings.provider)
        let (key, validated) = try await batchCall(settings, batchID: batchID, timeout: timeout)
        try await openRouter.deleteBatch(apiKey: key, batchID: validated, timeout: timeout)
    }

    private func verifyKey(_ key: String, for provider: Provider) async throws {
        switch provider {
        case .openrouter: try await openRouter.verifyKey(key)
        case .vercel: try await vercel.verifyKey(key)
        case .requesty: try await requesty.verifyKey(key)
        }
    }

    private func requireOperation(_ operation: ProviderOperation, for provider: Provider) throws {
        switch (provider, operation) {
        case (.openrouter, _), (.vercel, .keyStatus), (.vercel, .rerank):
            break
        case (.vercel, .decide), (.vercel, .choose),
             (.vercel, .submitBatch), (.vercel, .batchStatus), (.vercel, .batchResults),
             (.vercel, .cancelBatch), (.vercel, .deleteBatch),
             (.requesty, _):
            throw CamlockError(.invalidRequest)
        }
    }

    private func requireRequestPrivacy(_ privacy: Privacy, for provider: Provider) throws {
        if provider == .requesty, privacy != .standard {
            throw CamlockError(.invalidRequest)
        }
    }

    private func batchCall(
        _ settings: ConnectionSettings, batchID: String, timeout: TimeInterval,
    ) async throws -> (key: String, batchID: String) {
        let validated = try validateBatchID(batchID)
        try validateTimeout(timeout)
        return try await (requireKey(loadKey(settings)), validated)
    }

    func requireTask(_ name: String, allowSize: Bool = true) throws -> ModelTask {
        guard !isBlank(name) else {
            throw CamlockError(.invalidTask)
        }
        guard let task = tasks[ExactString(name)] else {
            throw CamlockError(.unknownTask)
        }
        if !allowSize, case .level = task.model {
            throw CamlockError(.invalidTask)
        }
        return task
    }

    func requireStore() throws -> any KeyStore {
        guard let keyStore else {
            throw CamlockError(.storeUnavailable)
        }
        return keyStore
    }

    func loadKey(_ settings: ConnectionSettings) async throws -> String? {
        guard settings.credentialSource == .appKey else {
            return try selectedKey(settings)
        }
        return try await offCooperativePool { try selectedKey(settings) }
    }

    func selectedKey(_ settings: ConnectionSettings) throws -> String? {
        switch settings.credentialSource {
        case .environment:
            guard let envVar = Self.envVars[settings.provider] else {
                throw CamlockError(.invalidSettings)
            }
            return environment(envVar)
        case .appKey:
            let store = try requireStore()
            do {
                return try store.getKey(for: settings.provider)
            } catch {
                throw CamlockError(.storeUnavailable)
            }
        }
    }
}

private enum ProviderOperation: Sendable, Hashable {
    case keyStatus
    case decide
    case choose
    case rerank
    case submitBatch
    case batchStatus
    case batchResults
    case cancelBatch
    case deleteBatch
}

private let keyStoreQueue = DispatchQueue(label: "camlock.key-store", attributes: .concurrent)

func offCooperativePool<Value: Sendable>(_ work: @escaping @Sendable () throws -> Value) async throws -> Value {
    try await withCheckedThrowingContinuation { continuation in
        keyStoreQueue.async {
            continuation.resume(with: Result { try work() })
        }
    }
}

func validateTimeout(_ timeout: TimeInterval) throws {
    guard timeout > 0, timeout <= .greatestFiniteMagnitude else {
        throw CamlockError(.invalidRequest)
    }
}

func requireKey(_ key: String?) throws -> String {
    guard let key, !isBlank(key) else {
        throw CamlockError(.missingKey)
    }
    guard key.utf8.allSatisfy({ (0x21 ... 0x7E).contains($0) }) else {
        throw CamlockError(.malformedKey)
    }
    return key
}

func positiveInt(_ value: Int?) throws -> Int? {
    if let value, value < 1 {
        throw CamlockError(.invalidRequest)
    }
    return value
}

func requireNonblank(_ value: String) throws {
    if isBlank(value) {
        throw CamlockError(.invalidRequest)
    }
}

private func batchItems(
    _ requests: [BatchRequest], reasoningEffort: ReasoningEffort?, maxTokens: Int?,
) throws -> [BatchItem] {
    guard !requests.isEmpty else {
        throw CamlockError(.invalidRequest)
    }
    var seen = Set<ExactString>()
    return try requests.map { request in
        guard !isBlank(request.id), seen.insert(ExactString(request.id)).inserted, !request.messages.isEmpty else {
            throw CamlockError(.invalidRequest)
        }
        return try BatchItem(
            id: request.id, messages: request.messages, reasoningEffort: request.reasoningEffort ?? reasoningEffort,
            maxTokens: positiveInt(request.maxOutputTokens) ?? maxTokens,
        )
    }
}

private func requireTexts(_ texts: [String]) throws {
    guard !texts.isEmpty, texts.allSatisfy({ !$0.isEmpty }) else {
        throw CamlockError(.invalidRequest)
    }
}

private func isQuestionKey(_ name: String) -> Bool {
    let bytes = name.utf8
    return (1 ... 64).contains(bytes.count) && bytes.allSatisfy { byte in
        isASCIIDigit(byte) || (UInt8(ascii: "A") ... UInt8(ascii: "Z")).contains(byte)
            || (UInt8(ascii: "a") ... UInt8(ascii: "z")).contains(byte)
            || byte == UInt8(ascii: "_") || byte == UInt8(ascii: "-")
    }
}
