struct BigUInt: Sendable, Hashable, Comparable {
    private(set) var limbs: [UInt32]

    init(_ value: UInt64 = 0) {
        self.init(limbs: [UInt32(truncatingIfNeeded: value), UInt32(truncatingIfNeeded: value >> 32)])
    }

    init(limbs: [UInt32]) {
        var trimmed = limbs
        while trimmed.last == 0 {
            trimmed.removeLast()
        }
        self.limbs = trimmed
    }

    init(validatedDigits digits: some Collection<UInt8>) {
        var value = BigUInt()
        var chunk: UInt32 = 0
        var chunkScale: UInt32 = 1
        for byte in digits {
            chunk = chunk * 10 + UInt32(byte - UInt8(ascii: "0"))
            chunkScale *= 10
            if chunkScale == 1_000_000_000 {
                value = value.multiplied(by: chunkScale, adding: chunk)
                chunk = 0
                chunkScale = 1
            }
        }
        self = chunkScale == 1 ? value : value.multiplied(by: chunkScale, adding: chunk)
    }

    var isZero: Bool {
        limbs.isEmpty
    }

    static func < (left: Self, right: Self) -> Bool {
        guard left.limbs.count == right.limbs.count else {
            return left.limbs.count < right.limbs.count
        }
        for (leftLimb, rightLimb) in zip(left.limbs.reversed(), right.limbs.reversed()) where leftLimb != rightLimb {
            return leftLimb < rightLimb
        }
        return false
    }

    func multiplied(by factor: UInt32, adding addend: UInt32 = 0) -> Self {
        var result: [UInt32] = []
        result.reserveCapacity(limbs.count + 1)
        var carry = UInt64(addend)
        for limb in limbs {
            let product = UInt64(limb) * UInt64(factor) + carry
            result.append(UInt32(truncatingIfNeeded: product))
            carry = product >> 32
        }
        result.append(UInt32(carry))
        return Self(limbs: result)
    }

    static func * (left: Self, right: Self) -> Self {
        guard !left.isZero, !right.isZero else {
            return Self()
        }
        var result = [UInt32](repeating: 0, count: left.limbs.count + right.limbs.count)
        for (leftIndex, leftLimb) in left.limbs.enumerated() {
            var carry: UInt64 = 0
            for (rightIndex, rightLimb) in right.limbs.enumerated() {
                let slot = leftIndex + rightIndex
                let product = UInt64(leftLimb) * UInt64(rightLimb) + UInt64(result[slot]) + carry
                result[slot] = UInt32(truncatingIfNeeded: product)
                carry = product >> 32
            }
            result[leftIndex + right.limbs.count] = UInt32(carry)
        }
        return Self(limbs: result)
    }

    static func % (left: Self, right: Self) -> Self {
        precondition(!right.isZero, "BigUInt division by zero")
        if left < right {
            return left
        }
        if right.limbs.count == 1 {
            let divisor = UInt64(right.limbs[0])
            let remainder = left.limbs.reversed().reduce(UInt64(0)) { (($0 << 32) | UInt64($1)) % divisor }
            return Self(remainder)
        }
        var division = KnuthDivision(dividend: left.limbs, divisor: right.limbs)
        return Self(limbs: division.remainder())
    }

    static func powerOfTen(_ exponent: Int) -> Self {
        var result = Self(1)
        var remaining = exponent
        while remaining >= 9 {
            result = result.multiplied(by: 1_000_000_000)
            remaining -= 9
        }
        while remaining > 0 {
            result = result.multiplied(by: 10)
            remaining -= 1
        }
        return result
    }

    static func power(_ base: Self, _ exponent: Int, modulus: Self) -> Self {
        var result = Self(1) % modulus
        var square = base % modulus
        var remaining = exponent
        while remaining > 0 {
            if remaining & 1 == 1 {
                result = (result * square) % modulus
            }
            remaining >>= 1
            if remaining > 0 {
                square = (square * square) % modulus
            }
        }
        return result
    }
}

private struct KnuthDivision {
    private var dividend: [UInt32]
    private let divisor: [UInt32]
    private let shift: Int

    init(dividend: [UInt32], divisor: [UInt32]) {
        shift = divisor[divisor.count - 1].leadingZeroBitCount
        self.divisor = Self.shiftedLeft(divisor, by: shift)
        self.dividend = Self.shiftedLeft(dividend, by: shift)
        if self.dividend.count == dividend.count {
            self.dividend.append(0)
        }
    }

    private static func shiftedLeft(_ limbs: [UInt32], by shift: Int) -> [UInt32] {
        guard shift > 0 else {
            return limbs
        }
        var result: [UInt32] = []
        result.reserveCapacity(limbs.count + 1)
        var carry: UInt32 = 0
        for limb in limbs {
            result.append(limb << UInt32(shift) | carry)
            carry = limb >> UInt32(32 - shift)
        }
        if carry != 0 {
            result.append(carry)
        }
        return result
    }

    mutating func remainder() -> [UInt32] {
        let count = divisor.count
        for offset in stride(from: dividend.count - count - 1, through: 0, by: -1) {
            let estimate = estimateQuotient(at: offset)
            if subtractMultiple(estimate, at: offset) {
                addBack(at: offset)
            }
        }
        let low = Array(dividend[0 ..< count])
        guard shift > 0 else {
            return low
        }
        return low.indices.map { index in
            let high = index + 1 < count ? low[index + 1] << UInt32(32 - shift) : 0
            return low[index] >> UInt32(shift) | high
        }
    }

    private func estimateQuotient(at offset: Int) -> UInt64 {
        let count = divisor.count
        let top = UInt64(divisor[count - 1])
        let next = UInt64(divisor[count - 2])
        let numerator = UInt64(dividend[offset + count]) << 32 | UInt64(dividend[offset + count - 1])
        var estimate = numerator / top
        var remainder = numerator % top
        while estimate > UInt64(UInt32.max)
            || estimate * next > (remainder << 32 | UInt64(dividend[offset + count - 2]))
        {
            estimate -= 1
            remainder += top
            if remainder > UInt64(UInt32.max) {
                break
            }
        }
        return estimate
    }

    private mutating func subtractMultiple(_ estimate: UInt64, at offset: Int) -> Bool {
        var borrow: Int64 = 0
        var carry: UInt64 = 0
        for index in divisor.indices {
            let product = estimate * UInt64(divisor[index]) + carry
            carry = product >> 32
            let difference = Int64(dividend[offset + index]) - borrow - Int64(product & 0xFFFF_FFFF)
            dividend[offset + index] = UInt32(truncatingIfNeeded: difference)
            borrow = difference < 0 ? 1 : 0
        }
        let top = Int64(dividend[offset + divisor.count]) - borrow - Int64(carry)
        dividend[offset + divisor.count] = UInt32(truncatingIfNeeded: top)
        return top < 0
    }

    private mutating func addBack(at offset: Int) {
        var carry: UInt64 = 0
        for index in divisor.indices {
            let sum = UInt64(dividend[offset + index]) + UInt64(divisor[index]) + carry
            dividend[offset + index] = UInt32(truncatingIfNeeded: sum)
            carry = sum >> 32
        }
        let top = UInt64(dividend[offset + divisor.count]) + carry
        dividend[offset + divisor.count] = UInt32(truncatingIfNeeded: top)
    }
}

struct ExactDecimal: Sendable, Hashable, Comparable {
    static let maximumDigits = 4096

    let isNegative: Bool
    let coefficient: BigUInt
    let exponent: Int
    let digitCount: Int
    let doubleValue: Double
    private let normalizedCoefficient: BigUInt
    private let normalizedExponent: Int
    private let normalizedDigitCount: Int

    init?(_ lexeme: String) {
        self.init(lexeme: lexeme, bounded: true)
    }

    init?(_ number: JSONNumber) {
        self.init(lexeme: number.lexeme, bounded: !number.isIntegerLexeme)
    }

    init(integer value: Int) {
        let parts = DecimalLexeme(isNegative: value < 0, digits: Array(String(value.magnitude).utf8), exponent: 0)
        self.init(parts: parts, doubleValue: Double(value))
    }

    private init?(lexeme: String, bounded: Bool) {
        guard !bounded || lexeme.utf8.count <= Self.maximumDigits,
              let parts = DecimalLexeme(lexeme),
              let doubleValue = Double(lexeme)
        else {
            return nil
        }
        self.init(parts: parts, doubleValue: doubleValue)
        if bounded, !doubleValue.isFinite || exponent.magnitude > UInt(Self.maximumDigits) {
            return nil
        }
        if bounded, doubleValue == 0, !isZero {
            return nil
        }
    }

    private init(parts: DecimalLexeme, doubleValue: Double) {
        let digits = parts.digits.drop { $0 == UInt8(ascii: "0") }
        let significant = digits.reversed().drop { $0 == UInt8(ascii: "0") }.reversed()
        isNegative = parts.isNegative
        exponent = parts.exponent
        self.doubleValue = doubleValue
        coefficient = BigUInt(validatedDigits: digits)
        digitCount = max(digits.count, 1)
        normalizedCoefficient = BigUInt(validatedDigits: significant)
        normalizedDigitCount = significant.count
        normalizedExponent = significant.isEmpty ? 0 : parts.exponent + digits.count - significant.count
    }

    var isZero: Bool {
        coefficient.isZero
    }

    var isInteger: Bool {
        isZero || normalizedExponent >= 0
    }

    var adjustedExponent: Int {
        exponent + digitCount - 1
    }

    private var signum: Int {
        isZero ? 0 : isNegative ? -1 : 1
    }

    func isMultiple(of divisor: Self) -> Bool {
        guard !divisor.isZero else {
            return false
        }
        guard !isZero else {
            return true
        }
        let shift = normalizedExponent - divisor.normalizedExponent
        guard shift >= 0 else {
            return false
        }
        let modulus = divisor.normalizedCoefficient
        let scale = BigUInt.power(BigUInt(10), shift, modulus: modulus)
        return ((normalizedCoefficient % modulus) * scale % modulus).isZero
    }

    static func == (left: Self, right: Self) -> Bool {
        left.signum == right.signum && left.normalizedCoefficient == right.normalizedCoefficient
            && left.normalizedExponent == right.normalizedExponent
    }

    func hash(into hasher: inout Hasher) {
        hasher.combine(signum)
        hasher.combine(normalizedCoefficient)
        hasher.combine(normalizedExponent)
    }

    static func < (left: Self, right: Self) -> Bool {
        guard left.signum == right.signum else {
            return left.signum < right.signum
        }
        let order = compareMagnitude(left, right)
        return left.signum > 0 ? order < 0 : order > 0
    }

    private static func compareMagnitude(_ left: Self, _ right: Self) -> Int {
        guard !left.isZero, !right.isZero else {
            return 0
        }
        let leftAdjusted = left.normalizedExponent + left.normalizedDigitCount
        let rightAdjusted = right.normalizedExponent + right.normalizedDigitCount
        guard leftAdjusted == rightAdjusted else {
            return leftAdjusted < rightAdjusted ? -1 : 1
        }
        let shift = left.normalizedExponent - right.normalizedExponent
        let leftValue = shift > 0 ? left.normalizedCoefficient * BigUInt.powerOfTen(shift) : left.normalizedCoefficient
        let rightValue = shift < 0 ? right.normalizedCoefficient * BigUInt.powerOfTen(-shift) : right
            .normalizedCoefficient
        return leftValue == rightValue ? 0 : leftValue < rightValue ? -1 : 1
    }
}

private struct DecimalLexeme {
    let isNegative: Bool
    let digits: [UInt8]
    let exponent: Int

    init(isNegative: Bool, digits: [UInt8], exponent: Int) {
        self.isNegative = isNegative
        self.digits = digits
        self.exponent = exponent
    }

    init?(_ lexeme: String) {
        var bytes = Array(lexeme.utf8)[...]
        isNegative = bytes.first == UInt8(ascii: "-")
        if isNegative {
            bytes = bytes.dropFirst()
        }
        let integer = bytes.prefix(while: Self.isDigit)
        bytes = bytes.dropFirst(integer.count)
        var fraction: ArraySlice<UInt8> = []
        if bytes.first == UInt8(ascii: ".") {
            fraction = bytes.dropFirst().prefix(while: Self.isDigit)
            guard !fraction.isEmpty else { return nil }
            bytes = bytes.dropFirst(fraction.count + 1)
        }
        guard !integer.isEmpty, let written = Self.parseExponent(bytes) else {
            return nil
        }
        let (scaled, overflow) = written.subtractingReportingOverflow(fraction.count)
        guard !overflow else {
            return nil
        }
        digits = Array(integer) + Array(fraction)
        exponent = scaled
    }

    private static func isDigit(_ byte: UInt8) -> Bool {
        byte >= UInt8(ascii: "0") && byte <= UInt8(ascii: "9")
    }

    private static func parseExponent(_ bytes: ArraySlice<UInt8>) -> Int? {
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
        guard !rest.isEmpty, rest.allSatisfy(isDigit) else {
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
