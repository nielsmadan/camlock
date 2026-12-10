struct SchemaURI: Sendable, Hashable {
    var scheme: String?
    var authority: String?
    var path: String
    var query: String?
    var fragment: String?

    init(parsing text: String) {
        let scalars = Array(text.unicodeScalars)
        var position = 0
        if let colon = scalars.firstIndex(where: { ":/?#".unicodeScalars.contains($0) }),
           scalars[colon] == ":", Self.isScheme(scalars[..<colon])
        {
            scheme = makeString(scalars[..<colon])
            position = colon + 1
        }
        if scalars[position...].starts(with: ["/", "/"]) {
            let start = position + 2
            let end = scalars[start...].firstIndex { "/?#".unicodeScalars.contains($0) } ?? scalars.count
            authority = makeString(scalars[start ..< end])
            position = end
        }
        let pathEnd = scalars[position...].firstIndex { $0 == "?" || $0 == "#" } ?? scalars.count
        path = makeString(scalars[position ..< pathEnd])
        position = pathEnd
        if position < scalars.count, scalars[position] == "?" {
            let end = scalars[(position + 1)...].firstIndex(of: "#") ?? scalars.count
            query = makeString(scalars[(position + 1) ..< end])
            position = end
        }
        if position < scalars.count, scalars[position] == "#" {
            fragment = makeString(scalars[(position + 1)...])
        }
    }

    var text: String {
        var result = ""
        if let scheme {
            result += scheme + ":"
        }
        if let authority {
            result += "//" + authority
        }
        result += path
        if let query {
            result += "?" + query
        }
        if let fragment {
            result += "#" + fragment
        }
        return result
    }

    func resolving(_ reference: SchemaURI) -> SchemaURI {
        var target = reference
        target.path = Self.removeDotSegments(reference.path)
        guard reference.scheme == nil else {
            return target
        }
        target.scheme = scheme
        guard reference.authority == nil else {
            return target
        }
        target.authority = authority
        if reference.path.isEmpty {
            target.path = path
            target.query = reference.query ?? query
        } else if reference.path.unicodeScalars.first != "/" {
            target.path = Self.removeDotSegments(merged(with: reference.path))
        }
        return target
    }

    private func merged(with relative: String) -> String {
        if authority != nil, path.isEmpty {
            return "/" + relative
        }
        let scalars = Array(path.unicodeScalars)
        guard let slash = scalars.lastIndex(of: "/") else {
            return relative
        }
        return makeString(scalars[...slash]) + relative
    }

    static func removeDotSegments(_ path: String) -> String {
        var input = Array(path.unicodeScalars)[...]
        var output: [Unicode.Scalar] = []
        while !input.isEmpty {
            if input.starts(with: ["." as Unicode.Scalar, ".", "/"]) {
                input.removeFirst(3)
            } else if input.starts(with: [".", "/"]) {
                input.removeFirst(2)
            } else if input.starts(with: ["/", ".", "/"]) {
                input.removeFirst(2)
            } else if input.elementsEqual(["/", "."]) {
                input = ["/"]
            } else if input.starts(with: ["/", ".", ".", "/"]) {
                input.removeFirst(3)
                removeLastSegment(&output)
            } else if input.elementsEqual(["/", ".", "."]) {
                input = ["/"]
                removeLastSegment(&output)
            } else if input.elementsEqual(["."]) || input.elementsEqual([".", "."]) {
                input = []
            } else {
                let start = input.first == "/" ? input.index(after: input.startIndex) : input.startIndex
                let end = input[start...].firstIndex(of: "/") ?? input.endIndex
                output.append(contentsOf: input[..<end])
                input = input[end...]
            }
        }
        return makeString(output[...])
    }

    private static func removeLastSegment(_ output: inout [Unicode.Scalar]) {
        output.removeSubrange((output.lastIndex(of: "/") ?? 0)...)
    }

    private static func isScheme(_ scalars: ArraySlice<Unicode.Scalar>) -> Bool {
        guard let first = scalars.first, first.isASCII, first.properties.isAlphabetic else {
            return false
        }
        return scalars.allSatisfy { scalar in
            scalar.isASCII && (scalar.properties.isAlphabetic || ("0" ... "9").contains(scalar)
                || "+-.".unicodeScalars.contains(scalar))
        }
    }
}

func makeString(_ scalars: some Sequence<Unicode.Scalar>) -> String {
    var view = String.UnicodeScalarView()
    view.append(contentsOf: scalars)
    return String(view)
}

func resolveURI(_ reference: String, against base: String) -> String {
    guard !base.isEmpty else {
        return reference
    }
    guard !reference.isEmpty else {
        return base
    }
    return SchemaURI(parsing: base).resolving(SchemaURI(parsing: reference)).text
}

func splitFragment(_ uri: String) -> (uri: String, fragment: String) {
    var parsed = SchemaURI(parsing: uri)
    let fragment = parsed.fragment ?? ""
    parsed.fragment = nil
    return (parsed.text, fragment)
}

func strippingTrailingHashes(_ text: String) -> String {
    var scalars = Array(text.unicodeScalars)
    while scalars.last == "#" {
        scalars.removeLast()
    }
    return makeString(scalars)
}

enum JSONPointer {
    static func segments(_ pointer: String) -> [String]? {
        guard pointer.unicodeScalars.first == "/", let decoded = percentDecoded(pointer) else {
            return nil
        }
        return exactSegments(makeString(decoded.unicodeScalars.dropFirst()), separator: "/")
    }

    static func unescaped(_ segment: String) -> String {
        makeString(replacing(replacing(Array(segment.unicodeScalars), "1", with: "/"), "0", with: "~"))
    }

    static func arrayIndex(_ segment: String) -> Int? {
        guard !segment.isEmpty, segment.utf8.allSatisfy({ $0 >= UInt8(ascii: "0") && $0 <= UInt8(ascii: "9") }) else {
            return nil
        }
        return Int(segment)
    }

    private static func replacing(
        _ scalars: [Unicode.Scalar], _ marker: Unicode.Scalar, with replacement: Unicode.Scalar,
    ) -> [Unicode.Scalar] {
        var output: [Unicode.Scalar] = []
        var index = 0
        while index < scalars.count {
            if scalars[index] == "~", index + 1 < scalars.count, scalars[index + 1] == marker {
                output.append(replacement)
                index += 2
            } else {
                output.append(scalars[index])
                index += 1
            }
        }
        return output
    }

    private static func percentDecoded(_ text: String) -> String? {
        let bytes = Array(text.utf8)
        var output: [UInt8] = []
        output.reserveCapacity(bytes.count)
        var index = 0
        while index < bytes.count {
            if bytes[index] == UInt8(ascii: "%"), index + 2 < bytes.count,
               let high = hexValue(bytes[index + 1]), let low = hexValue(bytes[index + 2])
            {
                output.append(high << 4 | low)
                index += 3
            } else {
                output.append(bytes[index])
                index += 1
            }
        }
        return strictUTF8String(output)
    }

    private static func hexValue(_ byte: UInt8) -> UInt8? {
        switch byte {
        case UInt8(ascii: "0") ... UInt8(ascii: "9"): byte - UInt8(ascii: "0")
        case UInt8(ascii: "a") ... UInt8(ascii: "f"): byte - UInt8(ascii: "a") + 10
        case UInt8(ascii: "A") ... UInt8(ascii: "F"): byte - UInt8(ascii: "A") + 10
        default: nil
        }
    }
}

func strictUTF8String(_ bytes: [UInt8]) -> String? {
    var scalars = String.UnicodeScalarView()
    var iterator = bytes.makeIterator()
    var decoder = UTF8()
    while true {
        switch decoder.decode(&iterator) {
        case let .scalarValue(scalar):
            scalars.append(scalar)
        case .emptyInput:
            return String(scalars)
        case .error:
            return nil
        }
    }
}
