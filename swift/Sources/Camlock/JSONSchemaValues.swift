func schemaValuesEqual(_ left: JSONValue, _ right: JSONValue) -> Bool {
    var pending = [(left, right)]
    while let (left, right) = pending.popLast() {
        switch (left, right) {
        case (.null, .null):
            continue
        case let (.bool(left), .bool(right)):
            guard left == right else { return false }
        case let (.number(left), .number(right)):
            guard schemaNumbersEqual(left, right) else { return false }
        case let (.string(left), .string(right)):
            guard exactEqual(left, right) else { return false }
        case let (.array(left), .array(right)):
            guard left.count == right.count else { return false }
            pending.append(contentsOf: zip(left, right))
        case let (.object(left), .object(right)):
            guard left.count == right.count else { return false }
            for entry in left.entries {
                guard let other = right[entry.key] else { return false }
                pending.append((entry.value, other))
            }
        default:
            return false
        }
    }
    return true
}

private func schemaNumbersEqual(_ left: JSONNumber, _ right: JSONNumber) -> Bool {
    guard let left = ExactDecimal(left), let right = ExactDecimal(right) else {
        return false
    }
    return left == right
}

func shallowSchemaHash(_ value: JSONValue) -> Int {
    var hasher = Hasher()
    combineSchemaHash(value, into: &hasher, depth: 0)
    return hasher.finalize()
}

private let maxSchemaHashDepth = 6

private func combineSchemaHash(_ value: JSONValue, into hasher: inout Hasher, depth: Int) {
    // Agrees with schemaValuesEqual; below the depth cap only the container shape is hashed.
    switch value {
    case .null:
        hasher.combine(0)
    case let .bool(flag):
        hasher.combine(1)
        hasher.combine(flag)
    case let .number(number):
        hasher.combine(2)
        hasher.combine(ExactDecimal(number))
    case let .string(text):
        hasher.combine(3)
        hasher.combine(ExactString(text))
    case let .array(items):
        hasher.combine(4)
        hasher.combine(items.count)
        if depth < maxSchemaHashDepth {
            for item in items {
                combineSchemaHash(item, into: &hasher, depth: depth + 1)
            }
        }
    case let .object(object):
        hasher.combine(5)
        hasher.combine(object.count)
        var sum = 0
        for entry in object.entries {
            var entryHasher = Hasher()
            entryHasher.combine(ExactString(entry.key))
            if depth < maxSchemaHashDepth {
                combineSchemaHash(entry.value, into: &entryHasher, depth: depth + 1)
            }
            sum = sum &+ entryHasher.finalize()
        }
        hasher.combine(sum)
    }
}

private func isTruthy(_ value: JSONValue) -> Bool {
    switch value {
    case .null: false
    case let .bool(flag): flag
    case let .number(number): !(ExactDecimal(number)?.isZero ?? (number.doubleValue == 0))
    case let .string(text): !text.isEmpty
    case let .array(items): !items.isEmpty
    case let .object(object): !object.isEmpty
    }
}

func mentionsRegex(_ value: JSONValue) -> Bool {
    var pending = [value]
    while let value = pending.popLast() {
        switch value {
        case let .object(object):
            if object["pattern"]?.stringValue != nil || object["patternProperties"].map(isTruthy) == true {
                return true
            }
            pending.append(contentsOf: object.entries.map(\.value))
        case let .array(items):
            pending.append(contentsOf: items)
        default:
            continue
        }
    }
    return false
}

func hasDuplicateKeys(_ value: JSONValue) -> Bool {
    var pending = [value]
    while let value = pending.popLast() {
        switch value {
        case let .object(object):
            if object.hasDuplicateKeys {
                return true
            }
            pending.append(contentsOf: object.entries.map(\.value))
        case let .array(items):
            pending.append(contentsOf: items)
        default:
            continue
        }
    }
    return false
}

func hasExactNumbers(_ value: JSONValue) -> Bool {
    var pending = [value]
    while let value = pending.popLast() {
        switch value {
        case let .number(number):
            guard isExactNumber(number) else {
                return false
            }
        case let .object(object):
            pending.append(contentsOf: object.entries.map(\.value))
        case let .array(items):
            pending.append(contentsOf: items)
        default:
            continue
        }
    }
    return true
}

private func isExactNumber(_ number: JSONNumber) -> Bool {
    let lexeme = number.lexeme.utf8
    let isInteger = !lexeme.contains { $0 == UInt8(ascii: ".") || $0 == UInt8(ascii: "e") || $0 == UInt8(ascii: "E") }
    guard JSONCodec.isNumberLexeme(number.lexeme) else {
        return false
    }
    if isInteger {
        return lexeme.filter { $0 != UInt8(ascii: "-") }.count <= JSONCodec.maximumIntegerDigits
    }
    return ExactDecimal(number.lexeme) != nil
}
