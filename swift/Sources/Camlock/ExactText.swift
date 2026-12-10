struct ExactString: Sendable, Hashable, CustomStringConvertible {
    let value: String

    init(_ value: String) {
        self.value = value
    }

    var description: String {
        value
    }

    static func == (left: Self, right: Self) -> Bool {
        exactEqual(left.value, right.value)
    }

    func hash(into hasher: inout Hasher) {
        hasher.combine(value.utf8.count)
        for byte in value.utf8 {
            hasher.combine(byte)
        }
    }
}

func exactEqual(_ left: String, _ right: String) -> Bool {
    left.utf8.elementsEqual(right.utf8)
}

func exactCase<Value: CaseIterable & RawRepresentable>(_ text: String, of _: Value.Type) -> Value?
    where Value.RawValue == String
{
    Value.allCases.first { exactEqual($0.rawValue, text) }
}

func isUnicodeWhitespace(_ scalar: Unicode.Scalar) -> Bool {
    switch scalar.value {
    case 0x09 ... 0x0D, 0x1C ... 0x20, 0x85, 0xA0, 0x1680, 0x2000 ... 0x200A, 0x2028, 0x2029, 0x202F, 0x205F,
         0x3000:
        true
    default:
        false
    }
}

func isBlank(_ text: String) -> Bool {
    text.unicodeScalars.allSatisfy(isUnicodeWhitespace)
}

func stripUnicodeWhitespace(_ text: String) -> String {
    let scalars = text.unicodeScalars
    guard let first = scalars.firstIndex(where: { !isUnicodeWhitespace($0) }),
          let last = scalars.lastIndex(where: { !isUnicodeWhitespace($0) })
    else {
        return ""
    }
    return String(scalars[first ... last])
}

func exactSegments(_ text: String, separator: Unicode.Scalar) -> [String] {
    text.unicodeScalars
        .split(separator: separator, omittingEmptySubsequences: false)
        .map { String(String.UnicodeScalarView($0)) }
}
