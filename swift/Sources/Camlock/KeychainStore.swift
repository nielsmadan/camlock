import CryptoKit
import Foundation
import LocalAuthentication
import Security

public enum KeychainMode: Sendable, Hashable {
    case dataProtection(accessGroup: String? = nil)
    /// The file-based login keychain; access may block on a system prompt for an untrusted binary.
    case legacyLogin
}

struct SecItemOperations: Sendable {
    let copyMatching: @Sendable (CFDictionary) -> (status: OSStatus, result: CFTypeRef?)
    let update: @Sendable (CFDictionary, CFDictionary) -> OSStatus
    let add: @Sendable (CFDictionary) -> OSStatus

    static let live = SecItemOperations(
        copyMatching: { query in
            var result: CFTypeRef?
            let status = SecItemCopyMatching(query, &result)
            return (status, result)
        },
        update: { query, changes in SecItemUpdate(query, changes) },
        add: { attributes in SecItemAdd(attributes, nil) },
    )
}

public struct KeychainStore: KeyStore, Sendable {
    let service: String
    let mode: KeychainMode
    let operations: SecItemOperations

    public init(appID: String, mode: KeychainMode = .dataProtection(accessGroup: nil)) throws {
        try self.init(appID: appID, mode: mode, operations: .live)
    }

    init(appID: String, mode: KeychainMode = .dataProtection(accessGroup: nil), operations: SecItemOperations) throws {
        guard !isBlank(appID) else {
            throw CamlockError(.invalidSettings)
        }
        let digest = SHA256.hash(data: Data(appID.utf8))
        service = "camlock:" + digest.map { String(format: "%02x", $0) }.joined()
        self.mode = mode
        self.operations = operations
    }

    public func getKey(for provider: Provider) throws -> String? {
        var query = itemQuery(for: provider)
        query[kSecMatchLimit as String] = kSecMatchLimitOne
        query[kSecReturnData as String] = true
        let (status, result) = operations.copyMatching(query as CFDictionary)
        if status == errSecItemNotFound {
            return nil
        }
        guard status == errSecSuccess, let data = result as? Data, let key = strictUTF8String(Array(data)) else {
            throw CamlockError(.storeUnavailable)
        }
        return key
    }

    public func setKey(_ key: String, for provider: Provider) throws {
        let data = Data(key.utf8)
        let query = itemQuery(for: provider) as CFDictionary
        let changes = [kSecValueData as String: data] as CFDictionary
        var status = operations.update(query, changes)
        if status == errSecItemNotFound {
            var attributes = itemQuery(for: provider)
            attributes[kSecValueData as String] = data
            if case .dataProtection = mode {
                attributes[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
            }
            status = operations.add(attributes as CFDictionary)
            if status == errSecDuplicateItem {
                status = operations.update(query, changes)
            }
        }
        guard status == errSecSuccess else {
            throw CamlockError(.storeUnavailable)
        }
    }

    private func itemQuery(for provider: Provider) -> [String: Any] {
        let context = LAContext()
        context.interactionNotAllowed = true
        var query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: provider.rawValue,
            kSecUseAuthenticationContext as String: context,
        ]
        switch mode {
        case let .dataProtection(accessGroup):
            query[kSecUseDataProtectionKeychain as String] = true
            query[kSecAttrSynchronizable as String] = false
            if let accessGroup {
                query[kSecAttrAccessGroup as String] = accessGroup
            }
        case .legacyLogin:
            query[kSecUseDataProtectionKeychain as String] = false
        }
        return query
    }
}
