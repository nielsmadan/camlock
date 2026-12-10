enum RegexDirection: Sendable {
    case forward
    case backward
}

enum RegexAnchor: Sendable {
    case start
    case end
    case wordBoundary
    case notWordBoundary
}

indirect enum RegexNode: Sendable {
    case empty
    case scalar(UInt32)
    case any
    case set(ScalarSet)
    case sequence([RegexNode])
    case alternation([RegexNode])
    case capture(RegexNode, index: Int)
    case quantified(RegexQuantified)
    case backreference(Int)
    case namedBackreference(ExactString)
    case anchor(RegexAnchor)
    case lookaround(RegexNode, ahead: Bool, negated: Bool)
}

struct RegexQuantified: Sendable {
    let body: RegexNode
    let min: Int
    let max: Int?
    let greedy: Bool
    let captures: Range<Int>
}

enum UnicodeProperty: Sendable {
    case anyScalar
    case ascii
    case assigned
    case categories(Set<Unicode.GeneralCategory>)
    case binary(any KeyPath<Unicode.Scalar.Properties, Bool> & Sendable)

    func matches(_ value: UInt32) -> Bool {
        guard let scalar = Unicode.Scalar(value) else {
            return false
        }
        switch self {
        case .anyScalar: return true
        case .ascii: return value < 0x80
        case .assigned: return scalar.properties.generalCategory != .unassigned
        case let .categories(set): return set.contains(scalar.properties.generalCategory)
        case let .binary(path): return scalar.properties[keyPath: path]
        }
    }
}

struct PropertyTest: Sendable {
    let property: UnicodeProperty
    let negated: Bool

    func matches(_ value: UInt32) -> Bool {
        property.matches(value) != negated
    }
}

struct ScalarSet: Sendable {
    private(set) var ranges: [ClosedRange<UInt32>] = []
    private(set) var properties: [PropertyTest] = []
    var negated = false

    init(ranges: [ClosedRange<UInt32>] = [], properties: [PropertyTest] = [], negated: Bool = false) {
        self.properties = properties
        self.negated = negated
        insert(ranges)
    }

    mutating func insert(_ newRanges: [ClosedRange<UInt32>]) {
        ranges = Self.normalized(ranges + newRanges)
    }

    mutating func insert(_ other: ScalarSet) {
        insert(other.ranges)
        properties += other.properties
    }

    func contains(_ value: UInt32) -> Bool {
        (rangesContain(value) || properties.contains { $0.matches(value) }) != negated
    }

    private func rangesContain(_ value: UInt32) -> Bool {
        var low = 0
        var high = ranges.count
        while low < high {
            let middle = (low + high) / 2
            let range = ranges[middle]
            if value < range.lowerBound {
                high = middle
            } else if value > range.upperBound {
                low = middle + 1
            } else {
                return true
            }
        }
        return false
    }

    static func normalized(_ ranges: [ClosedRange<UInt32>]) -> [ClosedRange<UInt32>] {
        var merged: [ClosedRange<UInt32>] = []
        for range in ranges.sorted(by: { $0.lowerBound < $1.lowerBound }) {
            if let last = merged.last, range.lowerBound <= last.upperBound &+ 1, last.upperBound != UInt32.max {
                merged[merged.count - 1] = last.lowerBound ... Swift.max(last.upperBound, range.upperBound)
            } else {
                merged.append(range)
            }
        }
        return merged
    }

    static func complement(_ ranges: [ClosedRange<UInt32>]) -> [ClosedRange<UInt32>] {
        var result: [ClosedRange<UInt32>] = []
        var next: UInt32 = 0
        for range in normalized(ranges) {
            if range.lowerBound > next {
                result.append(next ... range.lowerBound - 1)
            }
            next = range.upperBound + 1
        }
        if next <= maxScalar {
            result.append(next ... maxScalar)
        }
        return result
    }

    static let maxScalar: UInt32 = 0x10FFFF
    static let digits: [ClosedRange<UInt32>] = [0x30 ... 0x39]
    static let word: [ClosedRange<UInt32>] = [0x30 ... 0x39, 0x41 ... 0x5A, 0x5F ... 0x5F, 0x61 ... 0x7A]
    static let space: [ClosedRange<UInt32>] = [
        0x09 ... 0x0D, 0x20 ... 0x20, 0xA0 ... 0xA0, 0x1680 ... 0x1680, 0x2000 ... 0x200A, 0x2028 ... 0x2029,
        0x202F ... 0x202F, 0x205F ... 0x205F, 0x3000 ... 0x3000, 0xFEFF ... 0xFEFF,
    ]
}

func isRegexWordScalar(_ value: UInt32) -> Bool {
    (0x30 ... 0x39).contains(value) || (0x41 ... 0x5A).contains(value) || value == 0x5F
        || (0x61 ... 0x7A).contains(value)
}

func isRegexLineTerminator(_ value: UInt32) -> Bool {
    value == 0x0A || value == 0x0D || value == 0x2028 || value == 0x2029
}
