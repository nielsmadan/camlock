@testable import Camlock
import Foundation
import LocalAuthentication
import Security
import Testing

private final class SecItemRecorder: @unchecked Sendable {
    enum Call {
        case copy([String: Any])
        case update([String: Any], [String: Any])
        case add([String: Any])
    }

    private let lock = NSLock()
    private var recorded: [Call] = []
    private var copyStatus: OSStatus
    private var copyResult: CFTypeRef?
    private var updateStatuses: [OSStatus]
    private var addStatuses: [OSStatus]

    init(
        copyStatus: OSStatus = errSecSuccess, copyResult: CFTypeRef? = nil,
        updates: [OSStatus] = [], adds: [OSStatus] = [],
    ) {
        self.copyStatus = copyStatus
        self.copyResult = copyResult
        updateStatuses = updates
        addStatuses = adds
    }

    var calls: [Call] {
        lock.withLock { recorded }
    }

    var operations: SecItemOperations {
        SecItemOperations(
            copyMatching: { query in
                self.lock.withLock {
                    self.recorded.append(.copy(dictionary(query)))
                    return (self.copyStatus, self.copyResult)
                }
            },
            update: { query, changes in
                self.lock.withLock {
                    self.recorded.append(.update(dictionary(query), dictionary(changes)))
                    return self.updateStatuses.isEmpty ? errSecSuccess : self.updateStatuses.removeFirst()
                }
            },
            add: { attributes in
                self.lock.withLock {
                    self.recorded.append(.add(dictionary(attributes)))
                    return self.addStatuses.isEmpty ? errSecSuccess : self.addStatuses.removeFirst()
                }
            },
        )
    }
}

private func dictionary(_ value: CFDictionary) -> [String: Any] {
    (value as NSDictionary) as? [String: Any] ?? [:]
}

private func string(_ query: [String: Any], _ key: CFString) -> String? {
    query[key as String] as? String
}

private func bool(_ query: [String: Any], _ key: CFString) -> Bool? {
    query[key as String] as? Bool
}

private let myAppService = "camlock:4c9a75cca717efb68c856f26ba8250737f44e6980d33193c94fa0b8e9cd7618c"

private func expectItemQuery(_ query: [String: Any], mode: KeychainMode) throws {
    #expect(string(query, kSecClass) == kSecClassGenericPassword as String)
    #expect(string(query, kSecAttrService) == myAppService)
    #expect(string(query, kSecAttrAccount) == "openrouter")
    let context = try #require(query[kSecUseAuthenticationContext as String] as? LAContext)
    #expect(context.interactionNotAllowed)
    switch mode {
    case let .dataProtection(accessGroup):
        #expect(bool(query, kSecUseDataProtectionKeychain) == true)
        #expect(bool(query, kSecAttrSynchronizable) == false)
        #expect(string(query, kSecAttrAccessGroup) == accessGroup)
    case .legacyLogin:
        #expect(bool(query, kSecUseDataProtectionKeychain) == false)
        #expect(query[kSecAttrSynchronizable as String] == nil)
        #expect(query[kSecAttrAccessGroup as String] == nil)
    }
}

struct KeychainStoreTests {
    @Test(arguments: ["", " ", "\t\n", "\u{1C}\u{3000}"])
    func rejectsBlankAppID(appID: String) {
        #expect(throws: CamlockError(.invalidSettings)) {
            try KeychainStore(appID: appID)
        }
    }

    @Test func serviceMatchesPythonDigest() throws {
        let store = try KeychainStore(appID: "my-app", mode: .legacyLogin, operations: SecItemRecorder().operations)
        #expect(store.service == myAppService)
        let unicode = try KeychainStore(appID: "caf\u{E9}", operations: SecItemRecorder().operations)
        #expect(unicode.service == "camlock:850f7dc43910ff890f8879c0ed26fe697c93a067ad93a7d50f466a7028a9bf4e")
        #expect(try KeychainStore(appID: "my-app").service == myAppService)
    }

    @Test(arguments: [
        KeychainMode.dataProtection(accessGroup: nil),
        .dataProtection(accessGroup: "TEAMID.example.shared"),
        .legacyLogin,
    ])
    func readQueryAttributes(mode: KeychainMode) throws {
        let recorder = SecItemRecorder(copyResult: Data("sk-or-v1-key".utf8) as CFData)
        let store = try KeychainStore(appID: "my-app", mode: mode, operations: recorder.operations)
        #expect(try store.getKey(for: .openrouter) == "sk-or-v1-key")
        let calls = recorder.calls
        #expect(calls.count == 1)
        guard case let .copy(query)? = calls.first else {
            Issue.record("expected SecItemCopyMatching")
            return
        }
        try expectItemQuery(query, mode: mode)
        #expect(string(query, kSecMatchLimit) == kSecMatchLimitOne as String)
        #expect(bool(query, kSecReturnData) == true)
    }

    @Test func defaultModeIsDataProtectionWithoutAccessGroup() throws {
        let store = try KeychainStore(appID: "my-app")
        #expect(store.mode == .dataProtection(accessGroup: nil))
    }

    @Test(arguments: [
        KeychainMode.dataProtection(accessGroup: nil),
        .dataProtection(accessGroup: "TEAMID.example.shared"),
        .legacyLogin,
    ])
    func updatesExistingItem(mode: KeychainMode) throws {
        let recorder = SecItemRecorder()
        let store = try KeychainStore(appID: "my-app", mode: mode, operations: recorder.operations)
        try store.setKey("sk-or-v1-new", for: .openrouter)
        let calls = recorder.calls
        #expect(calls.count == 1)
        guard case let .update(query, changes)? = calls.first else {
            Issue.record("expected SecItemUpdate")
            return
        }
        try expectItemQuery(query, mode: mode)
        #expect(query[kSecMatchLimit as String] == nil)
        #expect(query[kSecReturnData as String] == nil)
        #expect(query[kSecValueData as String] == nil)
        #expect(changes.count == 1)
        #expect(changes[kSecValueData as String] as? Data == Data("sk-or-v1-new".utf8))
    }

    @Test(arguments: [
        KeychainMode.dataProtection(accessGroup: "TEAMID.example.shared"),
        .legacyLogin,
    ])
    func addsMissingItemAndRetriesUpdateAfterDuplicate(mode: KeychainMode) throws {
        let recorder = SecItemRecorder(updates: [errSecItemNotFound, errSecSuccess], adds: [errSecDuplicateItem])
        let store = try KeychainStore(appID: "my-app", mode: mode, operations: recorder.operations)
        try store.setKey("sk-or-v1-new", for: .openrouter)
        let calls = recorder.calls
        #expect(calls.count == 3)
        guard calls.count == 3, case .update = calls[0], case let .add(attributes) = calls[1],
              case let .update(query, changes) = calls[2]
        else {
            Issue.record("expected update, add, update")
            return
        }
        try expectItemQuery(attributes, mode: mode)
        try expectItemQuery(query, mode: mode)
        #expect(attributes[kSecValueData as String] as? Data == Data("sk-or-v1-new".utf8))
        #expect(changes[kSecValueData as String] as? Data == Data("sk-or-v1-new".utf8))
        if case .dataProtection = mode {
            #expect(string(attributes, kSecAttrAccessible) ==
                kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly as String)
        } else {
            #expect(attributes[kSecAttrAccessible as String] == nil)
        }
    }

    @Test func addSucceedsWithoutRetry() throws {
        let recorder = SecItemRecorder(updates: [errSecItemNotFound])
        let store = try KeychainStore(appID: "my-app", operations: recorder.operations)
        try store.setKey("sk-or-v1-new", for: .openrouter)
        #expect(recorder.calls.count == 2)
    }

    @Test(arguments: [
        ([errSecMissingEntitlement], [OSStatus]()),
        ([errSecInteractionNotAllowed], []),
        ([errSecItemNotFound], [errSecMissingEntitlement]),
        ([errSecItemNotFound], [errSecAuthFailed]),
        ([errSecItemNotFound, errSecItemNotFound], [errSecDuplicateItem]),
    ])
    func writeFailuresAreStoreUnavailable(updates: [OSStatus], adds: [OSStatus]) throws {
        let recorder = SecItemRecorder(updates: updates, adds: adds)
        let store = try KeychainStore(appID: "my-app", operations: recorder.operations)
        #expect(throws: CamlockError(.storeUnavailable)) {
            try store.setKey("sk-or-v1-new", for: .openrouter)
        }
    }

    @Test func missingItemReadsAsNil() throws {
        let recorder = SecItemRecorder(copyStatus: errSecItemNotFound)
        let store = try KeychainStore(appID: "my-app", operations: recorder.operations)
        #expect(try store.getKey(for: .openrouter) == nil)
    }

    @Test(arguments: [errSecMissingEntitlement, -34018, errSecInteractionNotAllowed, errSecAuthFailed, errSecParam])
    func readFailuresAreStoreUnavailable(status: OSStatus) throws {
        let recorder = SecItemRecorder(copyStatus: status, copyResult: Data("sk".utf8) as CFData)
        let store = try KeychainStore(appID: "my-app", operations: recorder.operations)
        #expect(throws: CamlockError(.storeUnavailable)) {
            try store.getKey(for: .openrouter)
        }
    }

    @Test(arguments: [[0xFF, 0xFE], [0x61, 0xED, 0xA0, 0x80], [0xC0, 0x80], nil] as [[UInt8]?])
    func unreadableItemsAreStoreUnavailable(bytes: [UInt8]?) throws {
        let result: CFTypeRef = bytes.map { Data($0) as CFData } ?? "text" as CFString
        let recorder = SecItemRecorder(copyResult: result)
        let store = try KeychainStore(appID: "my-app", operations: recorder.operations)
        #expect(throws: CamlockError(.storeUnavailable)) {
            try store.getKey(for: .openrouter)
        }
    }

    @Test func successWithoutDataIsStoreUnavailable() throws {
        let store = try KeychainStore(appID: "my-app", operations: SecItemRecorder().operations)
        #expect(throws: CamlockError(.storeUnavailable)) {
            try store.getKey(for: .openrouter)
        }
    }
}
