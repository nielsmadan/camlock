import Foundation

struct BatchItem: Sendable {
    let id: String
    let messages: [Message]
    let reasoningEffort: ReasoningEffort?
    let maxTokens: Int?
}

let batchItemErrors: [ExactString: ErrorCode] = providerErrors.merging(
    [
        "context_length_exceeded", "max_tokens_exceeded", "token_limit_exceeded", "string_too_long",
        "invalid_prompt", "payload_too_large", "unprocessable", "invalid_image", "image_too_large",
        "image_too_small", "unsupported_image_format", "image_not_found", "image_download_failed",
        "precondition_failed", "not_found",
    ].map { (ExactString($0), ErrorCode.invalidRequest) },
) { current, _ in current }

private let batchStatuses: [ExactString: BatchStatus] = [
    ExactString("validating"): .pending,
    ExactString("in_progress"): .inProgress,
    ExactString("finalizing"): .inProgress,
    ExactString("cancelling"): .cancelling,
    ExactString("completed"): .completed,
    ExactString("failed"): .failed,
    ExactString("expired"): .expired,
    ExactString("cancelled"): .cancelled,
]

private let submitRemap: [Int: ErrorCode] = [413: .invalidRequest]
private let statusRemap: [Int: ErrorCode] = [404: .batchNotFound, 410: .batchExpired]
private let resultsRemap: [Int: ErrorCode] = [
    404: .batchNotFound, 409: .batchNotReady, 410: .batchExpired, 413: .invalidResponse,
]
private let cancelRemap: [Int: ErrorCode] = [404: .batchNotFound, 409: .invalidRequest]
private let deleteRemap: [Int: ErrorCode] = [404: .batchNotFound, 409: .batchNotReady]

func validateBatchPrivacy(_ privacy: Privacy) throws {
    switch privacy {
    case .zdr: throw CamlockError(.privacyUnavailable)
    case .standard, .noTraining: break
    }
}

func validateBatchID(_ batchID: String) throws -> String {
    guard !isBlank(batchID), !batchID.unicodeScalars.contains("/"), !exactEqual(batchID, "."),
          !exactEqual(batchID, "..")
    else {
        throw CamlockError(.invalidRequest)
    }
    return batchID
}

@Sendable private func isNonBatchError(_ result: JSONObject) -> Bool {
    if result["id"]?.stringValue != nil, isExactString(result["status"], "failed") {
        return false
    }
    return isPresent(result["error"])
}

extension OpenRouter {
    func submitBatch(_ call: ProviderCall, items: [BatchItem], schema: PreparedSchema?) async throws -> BatchJob {
        try validateBatchPrivacy(call.privacy)
        let entries: [JSONValue] = items.map { item in
            let body = completionBody(
                model: call.model, messages: item.messages, schema: schema, reasoningEffort: item.reasoningEffort,
                maxTokens: item.maxTokens,
            )
            return .object(orderedObject([("custom_id", .string(item.id)), ("body", .object(orderedObject(body)))]))
        }
        let payload = orderedObject([
            ("endpoint", "/v1/chat/completions"), ("model", .string(call.model)), ("requests", .array(entries)),
        ])
        let result = try await batchRequest(
            apiKey: call.apiKey, method: .post, path: "v1/batches", timeout: call.timeout, remap: submitRemap,
            payload: payload, isEmbeddedError: isNonBatchError,
        )
        return try Self.batchJob(result.object, status: result.status)
    }

    func batchStatus(apiKey: String, batchID: String, timeout: TimeInterval) async throws -> BatchJob {
        let result = try await batchRequest(
            apiKey: apiKey, method: .get, path: "v1/batches/\(batchID)", timeout: timeout, remap: statusRemap,
            isEmbeddedError: isNonBatchError,
        )
        return try Self.batchJob(result.object, status: result.status)
    }

    func cancelBatch(apiKey: String, batchID: String, timeout: TimeInterval) async throws -> BatchJob {
        let result = try await batchRequest(
            apiKey: apiKey, method: .post, path: "v1/batches/\(batchID)/cancel", timeout: timeout,
            remap: cancelRemap, isEmbeddedError: isNonBatchError,
        )
        return try Self.batchJob(result.object, status: result.status)
    }

    func deleteBatch(apiKey: String, batchID: String, timeout: TimeInterval) async throws {
        let result = try await batchRequest(
            apiKey: apiKey, method: .delete, path: "v1/batches/\(batchID)", timeout: timeout, remap: deleteRemap,
        )
        guard nonblankString(result.object["id"]) != nil else {
            throw CamlockError(.invalidResponse, statusCode: result.status)
        }
    }

    func batchResults(
        apiKey: String, batchID: String, schema: PreparedSchema?, timeout: TimeInterval,
        page: (cursor: String?, limit: Int?),
    ) async throws -> BatchResultsPage {
        let limit = page.limit
        var query: [(name: String, value: String)] = []
        if let cursor = page.cursor {
            query.append(("cursor", cursor))
        }
        if let limit {
            query.append(("limit", String(limit)))
        }
        let result = try await batchRequest(
            apiKey: apiKey, method: .get, path: "v1/batches/\(batchID)/results", timeout: timeout,
            remap: resultsRemap, query: query,
        )
        let status = result.status
        let (entries, hasMore, nextCursor) = try Self.resultsEnvelope(result.object, limit: limit, status: status)
        var results: [BatchResult] = []
        results.reserveCapacity(entries.count)
        if let schema {
            let validator = BatchSchemaValidator(schema: schema, pageTimeout: timeout, limits: limits)
            for (item, customID) in entries {
                try validator.checkBudget(statusCode: status)
                try await results.append(Self.batchResult(item, id: customID, validator: validator))
            }
            try validator.checkBudget(statusCode: status)
        } else {
            for (item, customID) in entries {
                try await results.append(Self.batchResult(item, id: customID, validator: nil))
            }
        }
        return BatchResultsPage(
            provider: .openrouter, batchID: batchID, results: results, hasMore: hasMore, nextCursor: nextCursor,
        )
    }

    private func batchRequest(
        apiKey: String, method: HTTPMethod, path: String, timeout: TimeInterval, remap: [Int: ErrorCode],
        payload: JSONObject? = nil, query: [(name: String, value: String)] = [],
        isEmbeddedError: (@Sendable (JSONObject) -> Bool)? = nil,
    ) async throws -> ProviderResult {
        do {
            return try await request(
                apiKey: apiKey, method: method, path: path, timeout: timeout, payload: payload, query: query,
                isEmbeddedError: isEmbeddedError,
            )
        } catch let error as CamlockError {
            guard let mapped = remap[error.statusCode ?? 0] else {
                throw error
            }
            throw CamlockError(mapped, statusCode: error.statusCode, retryAfter: error.retryAfter)
        }
    }

    static func batchJob(_ result: JSONObject, status: Int) throws -> BatchJob {
        guard let id = nonblankString(result["id"]),
              let batchStatus = result["status"]?.stringValue.flatMap({ exactLookup(batchStatuses, $0) })
        else {
            throw CamlockError(.invalidResponse, statusCode: status)
        }
        return BatchJob(
            provider: .openrouter,
            id: id,
            status: batchStatus,
            model: nonblankString(result["model"]),
            counts: batchCounts(result["request_counts"]),
            createdAt: nonnegativeInt(result["created_at"]),
            expiresAt: nonnegativeInt(result["expires_at"]),
            finalizedAt: nonnegativeInt(result["finalized_at"]),
            usage: completionUsage(result),
        )
    }

    private static func batchCounts(_ value: JSONValue?) -> BatchCounts? {
        guard case let .object(counts)? = value, let total = nonnegativeInt(counts["total"]),
              let completed = nonnegativeInt(counts["completed"]), let failed = nonnegativeInt(counts["failed"])
        else {
            return nil
        }
        return BatchCounts(total: total, completed: completed, failed: failed)
    }

    private static func resultsEnvelope(
        _ result: JSONObject, limit: Int?, status: Int,
    ) throws -> (entries: [(JSONObject, String)], hasMore: Bool, nextCursor: String?) {
        let invalid = CamlockError(.invalidResponse, statusCode: status)
        guard let data = result["data"]?.arrayValue else {
            throw invalid
        }
        if let limit, data.count > limit {
            throw invalid
        }
        let rawCursor = nonNull(result["next_cursor"])
        guard case let .bool(hasMore)? = result["has_more"] else {
            throw invalid
        }
        var nextCursor: String?
        if let rawCursor {
            guard let cursor = nonblankString(rawCursor) else {
                throw invalid
            }
            nextCursor = cursor
        }
        if hasMore, nextCursor == nil {
            throw invalid
        }
        var seen = Set<ExactString>()
        let entries = try data.map { item in
            guard case let .object(object) = item, let customID = nonblankString(object["custom_id"]),
                  seen.insert(ExactString(customID)).inserted
            else {
                throw invalid
            }
            return (object, customID)
        }
        return (entries, hasMore, nextCursor)
    }

    static func batchItemError(_ error: JSONValue) -> ErrorCode {
        guard case let .object(details) = error else {
            return .invalidResponse
        }
        if let type = details["error_type"]?.stringValue, let code = exactLookup(batchItemErrors, type) {
            return code
        }
        if let type = details["metadata"]?.objectValue?["error_type"]?.stringValue,
           let code = exactLookup(batchItemErrors, type)
        {
            return code
        }
        if let numeric = integerValue(details["code"]), let code = statusErrors[numeric] {
            return code
        }
        if isExactString(details["type"], "invalid_request_error") {
            return .invalidRequest
        }
        return .providerError
    }

    static func failsPage(_ error: CamlockError, validator: BatchSchemaValidator?) -> Bool {
        error.code == .validationUnavailable || (error.code == .timeout && validator?.budgetExhausted == true)
    }

    private static func batchResult(
        _ item: JSONObject, id: String, validator: BatchSchemaValidator?,
    ) async throws -> BatchResult {
        let response = nonNull(item["response"])
        let error = nonNull(item["error"])
        if (response == nil) == (error == nil) {
            return BatchResult(id: id, completion: nil, error: .invalidResponse)
        }
        if let error {
            return BatchResult(id: id, completion: nil, error: batchItemError(error))
        }
        guard case let .object(itemResponse)? = response, let status = integerValue(itemResponse["status_code"]),
              (100 ... 599).contains(status)
        else {
            return BatchResult(id: id, completion: nil, error: .invalidResponse)
        }
        let body = itemResponse["body"]
        guard (200 ..< 300).contains(status) else {
            let code = providerError(status: status, details: body?.objectValue?["error"]).code
            return BatchResult(id: id, completion: nil, error: code, statusCode: status)
        }
        guard case let .object(body)? = body else {
            return BatchResult(id: id, completion: nil, error: .invalidResponse, statusCode: status)
        }
        if isPresent(body["error"]) {
            let code = providerError(status: status, details: body["error"]).code
            return BatchResult(id: id, completion: nil, error: code, statusCode: status)
        }
        do {
            let (model, text) = try completionFields(body, status: status, errorMapper: Self.providerError)
            let parsed = try await validator?.validate(text: text, statusCode: status)
            let completion = Completion(
                provider: .openrouter, model: model, text: text, parsed: parsed, usage: completionUsage(body),
            )
            return BatchResult(id: id, completion: completion, error: nil, statusCode: status)
        } catch let error as CamlockError {
            if failsPage(error, validator: validator) {
                throw error
            }
            return BatchResult(id: id, completion: nil, error: error.code, statusCode: status)
        }
    }
}
