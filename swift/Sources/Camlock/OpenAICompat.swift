import Foundation

private let maximumPriceExponent = 30
private let maximumDecimalDigits = 38

func messagePayload(_ messages: [Message]) -> JSONValue {
    .array(messages.map { .object(orderedObject([
        ("role", .string($0.role.rawValue)),
        ("content", .string($0.content)),
    ])) })
}

func completionBody(
    model: String, messages: [Message], schema: PreparedSchema?, reasoningEffort: ReasoningEffort?,
    maxTokens: Int?,
) -> [(String, JSONValue)] {
    var body: [(String, JSONValue)] = [
        ("model", .string(model)), ("messages", messagePayload(messages)), ("stream", false),
    ]
    if let reasoningEffort {
        body.append(("reasoning", .object(orderedObject([("effort", .string(reasoningEffort.rawValue))]))))
    }
    if let maxTokens {
        body.append(("max_tokens", .number(JSONNumber(integer: maxTokens))))
    }
    if let schema {
        let format = orderedObject([
            ("name", "camlock_response"), ("strict", true), ("schema", .object(schema.wire)),
        ])
        body.append(("response_format", .object(orderedObject([
            ("type", "json_schema"), ("json_schema", .object(format)),
        ]))))
    }
    return body
}

func responseModel(_ result: JSONObject, status: Int) throws -> String {
    guard let model = result["model"]?.stringValue, !isBlank(model) else {
        throw CamlockError(.invalidResponse, statusCode: status)
    }
    return model
}

func completionFields(
    _ result: JSONObject, status: Int, errorMapper: ErrorMapper,
) throws -> (model: String, text: String) {
    guard let choices = result["choices"]?.arrayValue, let first = choices.first?.objectValue,
          choices.allSatisfy({ $0.objectValue != nil })
    else {
        throw CamlockError(.invalidResponse, statusCode: status)
    }
    for case let .object(choice) in choices where isPresent(choice["error"]) {
        throw errorMapper(status, choice["error"], nil)
    }
    try checkFinish(first, status: status)
    let model = try responseModel(result, status: status)
    guard case let .object(message)? = first["message"] else {
        throw CamlockError(.invalidResponse, statusCode: status)
    }
    let content = message["content"]
    if isPresent(content), content?.stringValue == nil {
        throw CamlockError(.invalidResponse, statusCode: status)
    }
    guard let text = content?.stringValue, !isBlank(text), !isTruthy(message["tool_calls"]),
          !isTruthy(message["function_call"])
    else {
        throw CamlockError(.incompleteResponse, statusCode: status)
    }
    return (model, text)
}

private func checkFinish(_ choice: JSONObject, status: Int) throws {
    let finish = choice["finish_reason"]
    if isExactString(finish, "error") {
        throw CamlockError(.providerError, statusCode: status)
    }
    if isExactString(finish, "content_filter") || isTruthy(choice["message"]?.objectValue?["refusal"]) {
        throw CamlockError(.contentFiltered, statusCode: status)
    }
    if isPresent(finish), finish?.stringValue == nil {
        throw CamlockError(.invalidResponse, statusCode: status)
    }
    guard isExactString(finish, "stop") else {
        throw CamlockError(.incompleteResponse, statusCode: status)
    }
}

func usage(_ result: JSONObject, promptField: String, completionField: String?) -> Usage? {
    guard case let .object(usage)? = result["usage"] else {
        return nil
    }
    var completion: Int?
    var reasoning: Int?
    if let completionField {
        completion = nonnegativeInt(usage[completionField])
        if case let .object(details)? = usage["\(completionField)_details"] {
            reasoning = nonnegativeInt(details["reasoning_tokens"])
        }
    }
    return Usage(
        promptTokens: nonnegativeInt(usage[promptField]),
        completionTokens: completion,
        reasoningTokens: reasoning,
        cost: nonnegativeFloat(usage["cost"]),
    )
}

func completionUsage(_ result: JSONObject) -> Usage? {
    usage(result, promptField: "prompt_tokens", completionField: "completion_tokens")
}

func embeddingVectors(_ value: JSONValue?, count: Int, dimensions: Int?, status: Int) throws -> [[Double]] {
    let invalid = CamlockError(.invalidResponse, statusCode: status)
    guard let data = value?.arrayValue, data.count == count else {
        throw invalid
    }
    let items = try data.map { item in
        guard let object = item.objectValue else {
            throw invalid
        }
        return object
    }
    let indexed = items.filter { $0.containsExactKey("index") }
    var ordered = items
    if !indexed.isEmpty {
        let indices = indexed.map { integerValue($0["index"]) }
        guard indexed.count == count, indices.allSatisfy({ $0 != nil }),
              indices.compactMap(\.self).sorted() == Array(0 ..< count)
        else {
            throw invalid
        }
        ordered = zip(indices.compactMap(\.self), items).sorted { $0.0 < $1.0 }.map(\.1)
    }
    let vectors = try ordered.map { try vector($0["embedding"], status: status) }
    let length = vectors[0].count
    guard vectors.allSatisfy({ $0.count == length }), dimensions.map({ $0 == length }) ?? true else {
        throw invalid
    }
    return vectors
}

private func vector(_ value: JSONValue?, status: Int) throws -> [Double] {
    var numbers: [Double?]
    switch value {
    case let .string(text)?:
        guard let raw = decodeBase64(text), !raw.isEmpty, raw.count.isMultiple(of: 4) else {
            throw CamlockError(.invalidResponse, statusCode: status)
        }
        numbers = littleEndianFloats(raw)
    case let .array(items)?:
        numbers = items.map(finiteFloat)
    default:
        numbers = []
    }
    let values = numbers.compactMap(\.self)
    guard !values.isEmpty, values.count == numbers.count else {
        throw CamlockError(.invalidResponse, statusCode: status)
    }
    return values
}

private func littleEndianFloats(_ raw: [UInt8]) -> [Double?] {
    raw.withUnsafeBytes { buffer in
        stride(from: 0, to: buffer.count, by: 4).map { offset in
            let bits = UInt32(littleEndian: buffer.loadUnaligned(fromByteOffset: offset, as: UInt32.self))
            let number = Double(Float(bitPattern: bits))
            return number.isFinite ? number : nil
        }
    }
}

func decodeBase64(_ text: String) -> [UInt8]? {
    let bytes = Array(text.utf8)
    guard bytes.count.isMultiple(of: 4) else {
        return nil
    }
    let padding = bytes.reversed().prefix { $0 == UInt8(ascii: "=") }.count
    guard padding <= 2, !(bytes.count == padding && padding > 0) else {
        return nil
    }
    var sextets: [UInt8] = []
    sextets.reserveCapacity(bytes.count - padding)
    for byte in bytes.dropLast(padding) {
        guard let sextet = base64Value(byte) else {
            return nil
        }
        sextets.append(sextet)
    }
    var output: [UInt8] = []
    output.reserveCapacity(sextets.count * 3 / 4)
    var accumulator: UInt32 = 0
    var bits = 0
    for sextet in sextets {
        accumulator = (accumulator << 6) | UInt32(sextet)
        bits += 6
        if bits >= 8 {
            bits -= 8
            output.append(UInt8(truncatingIfNeeded: accumulator >> UInt32(bits)))
        }
    }
    return output
}

private func base64Value(_ byte: UInt8) -> UInt8? {
    switch byte {
    case UInt8(ascii: "A") ... UInt8(ascii: "Z"): byte - UInt8(ascii: "A")
    case UInt8(ascii: "a") ... UInt8(ascii: "z"): byte - UInt8(ascii: "a") + 26
    case UInt8(ascii: "0") ... UInt8(ascii: "9"): byte - UInt8(ascii: "0") + 52
    case UInt8(ascii: "+"): 62
    case UInt8(ascii: "/"): 63
    default: nil
    }
}

func rankedDocuments(_ value: JSONValue?, count: Int, limit: Int, status: Int) throws -> [RankedDocument] {
    guard let results = value?.arrayValue, !results.isEmpty, results.count <= limit else {
        throw CamlockError(.invalidResponse, statusCode: status)
    }
    var seen = Set<Int>()
    var ranked: [RankedDocument] = []
    for item in results {
        let object = item.objectValue
        guard let index = integerValue(object?["index"]), (0 ..< count).contains(index),
              seen.insert(index).inserted, let score = finiteFloat(object?["relevance_score"])
        else {
            throw CamlockError(.invalidResponse, statusCode: status)
        }
        ranked.append(RankedDocument(index: index, relevanceScore: score))
    }
    return ranked.enumerated()
        .sorted { left, right in
            left.element.relevanceScore > right.element.relevanceScore
                || (left.element.relevanceScore == right.element.relevanceScore && left.offset < right.offset)
        }
        .map(\.element)
}

func price(_ value: JSONValue?) -> Decimal? {
    value?.stringValue.flatMap(parsePriceLexeme)
}

func numericOrStringPrice(_ value: JSONValue?) -> Decimal? {
    switch value {
    case let .string(text)?: parsePriceLexeme(text)
    case let .number(number)?: parsePriceLexeme(number.lexeme)
    default: nil
    }
}

private func parsePriceLexeme(_ text: String) -> Decimal? {
    guard let lexeme = PriceLexeme(text) else {
        return nil
    }
    let significant = lexeme.digits.drop { $0 == UInt8(ascii: "0") }
    let trimmed = Array(significant.reversed().drop { $0 == UInt8(ascii: "0") }.reversed())
    let (adjusted, overflow) = lexeme.exponent.addingReportingOverflow(max(significant.count, 1) - 1)
    guard !overflow, (-maximumPriceExponent ... maximumPriceExponent).contains(adjusted) else {
        return nil
    }
    guard !trimmed.isEmpty else {
        return Decimal.zero
    }
    let kept = trimmed.prefix(maximumDecimalDigits)
    var coefficient = Decimal.zero
    for digit in kept {
        coefficient = coefficient * 10 + Decimal(Int(digit - UInt8(ascii: "0")))
    }
    if trimmed.count > kept.count, trimmed[kept.count] >= UInt8(ascii: "5") {
        coefficient += 1
    }
    let exponent = lexeme.exponent + significant.count - kept.count
    let result = Decimal(sign: .plus, exponent: exponent, significand: coefficient)
    return result.isNaN ? nil : result
}

private struct PriceLexeme {
    let digits: [UInt8]
    let exponent: Int

    init?(_ text: String) {
        let bytes = Array(text.utf8)
        let integer = bytes.prefix(while: isASCIIDigit)
        guard !integer.isEmpty else {
            return nil
        }
        var rest = bytes.dropFirst(integer.count)
        var fraction: ArraySlice<UInt8> = []
        if rest.first == UInt8(ascii: ".") {
            fraction = rest.dropFirst().prefix(while: isASCIIDigit)
            guard !fraction.isEmpty else {
                return nil
            }
            rest = rest.dropFirst(fraction.count + 1)
        }
        guard let written = Self.exponent(rest) else {
            return nil
        }
        let (scaled, overflow) = written.subtractingReportingOverflow(fraction.count)
        guard !overflow else {
            return nil
        }
        digits = Array(integer) + Array(fraction)
        exponent = scaled
    }

    private static func exponent(_ bytes: ArraySlice<UInt8>) -> Int? {
        guard let marker = bytes.first else {
            return 0
        }
        guard marker == UInt8(ascii: "e") || marker == UInt8(ascii: "E") else {
            return nil
        }
        var rest = bytes.dropFirst()
        let negative = rest.first == UInt8(ascii: "-")
        if negative || rest.first == UInt8(ascii: "+") {
            rest = rest.dropFirst()
        }
        guard !rest.isEmpty, rest.allSatisfy(isASCIIDigit) else {
            return nil
        }
        var value = 0
        for byte in rest {
            let (scaled, multiplyOverflow) = value.multipliedReportingOverflow(by: 10)
            let (next, addOverflow) = scaled.addingReportingOverflow(Int(byte - UInt8(ascii: "0")))
            guard !multiplyOverflow, !addOverflow else {
                return nil
            }
            value = next
        }
        return negative ? -value : value
    }
}
