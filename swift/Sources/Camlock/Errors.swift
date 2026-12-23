import Foundation

public enum ErrorCode: String, Sendable, Hashable, CaseIterable {
    case invalidSettings = "invalid_settings"
    case invalidTask = "invalid_task"
    case unknownTask = "unknown_task"
    case invalidRequest = "invalid_request"
    case invalidSchema = "invalid_schema"
    case validationUnavailable = "validation_unavailable"
    case missingKey = "missing_key"
    case malformedKey = "malformed_key"
    case keyRejected = "key_rejected"
    case managementKey = "management_key"
    case storeUnavailable = "store_unavailable"
    case creditsRequired = "credits_required"
    case rateLimited = "rate_limited"
    case forbidden
    case networkError = "network_error"
    case timeout
    case providerError = "provider_error"
    case privacyUnavailable = "privacy_unavailable"
    case invalidResponse = "invalid_response"
    case incompleteResponse = "incomplete_response"
    case contentFiltered = "content_filtered"
    case invalidStructuredOutput = "invalid_structured_output"
    case batchNotFound = "batch_not_found"
    case batchNotReady = "batch_not_ready"
    case batchExpired = "batch_expired"

    var message: String {
        switch self {
        case .invalidSettings: "Use a supported provider and credential_source in settings."
        case .invalidTask:
            "Use a registered task with a unique nonblank name and a model policy this request supports."
        case .unknownTask: "Choose a task registered with this Camlock client."
        case .invalidRequest: "Camlock received an invalid request."
        case .invalidSchema: "Supply a valid object JSON Schema."
        case .validationUnavailable: "Camlock could not run structured output validation."
        case .missingKey: "Set the selected provider's API key variable or configure a dedicated app key."
        case .malformedKey: "Replace the selected key with a regular provider API key without whitespace."
        case .keyRejected: "The provider rejected the selected API key."
        case .managementKey: "Use a regular OpenRouter API key for this operation."
        case .storeUnavailable: "Camlock could not access the app credential store."
        case .creditsRequired: "The provider requires available credits for this request."
        case .rateLimited: "The provider rate limited the request."
        case .forbidden: "The provider denied permission for this request."
        case .networkError: "Camlock could not reach the provider."
        case .timeout: "The provider request or structured output validation timed out."
        case .providerError: "The provider could not complete the request."
        case .privacyUnavailable: "No provider endpoint for this model meets the required privacy settings."
        case .invalidResponse: "The provider returned an invalid response."
        case .incompleteResponse: "The provider returned an incomplete completion."
        case .contentFiltered: "The provider filtered the response."
        case .invalidStructuredOutput: "The completion did not match the JSON Schema."
        case .batchNotFound: "The batch job was not found."
        case .batchNotReady: "The batch job has not finished yet."
        case .batchExpired: "The batch results are no longer available."
        }
    }
}

public struct CamlockError: Error, Sendable, Hashable, CustomStringConvertible, LocalizedError {
    public let code: ErrorCode
    public let statusCode: Int?
    public let retryAfter: Double?

    public var message: String {
        code.message
    }

    public var description: String {
        code.message
    }

    public var errorDescription: String? {
        code.message
    }

    public init(_ code: ErrorCode, statusCode: Int? = nil, retryAfter: Double? = nil) {
        self.code = code
        self.statusCode = statusCode
        self.retryAfter = retryAfter
    }
}
