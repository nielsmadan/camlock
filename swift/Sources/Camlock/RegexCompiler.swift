enum RegexScalarTest: Sendable {
    case scalar(UInt32)
    case any
    case set(Int)
}

struct RegexLoop: Sendable {
    let min: Int
    let max: Int
    let greedy: Bool
    let counter: Int
    let start: Int
    let head: Int
    let body: Int
    let exit: Int
}

struct RegexSingleRepeat: Sendable {
    let test: RegexScalarTest
    let min: Int
    let max: Int
    let greedy: Bool
    let direction: RegexDirection
}

struct RegexLook: Sendable {
    let negated: Bool
    let continuation: Int
}

enum RegexInstruction: Sendable {
    case consume(RegexScalarTest, RegexDirection)
    case repeatSingle(Int)
    case split(Int, Int)
    case jump(Int)
    case save(Int)
    case clear(Range<Int>)
    case loopEnter(Int)
    case loopHead(Int)
    case loopTail(Int)
    case anchor(RegexAnchor)
    case backreference(Int, RegexDirection)
    case lookaround(Int)
    case lookaroundEnd
    case match
}

struct RegexProgram: Sendable {
    var instructions: [RegexInstruction] = []
    var sets: [ScalarSet] = []
    var loops: [RegexLoop] = []
    var repeats: [RegexSingleRepeat] = []
    var looks: [RegexLook] = []
    var captureCount = 0
    var anchoredStart = false
    var splitCount = 0

    var registerCount: Int {
        2 * captureCount + 2 * loops.count
    }

    var branchSites: Int {
        splitCount + loops.count + repeats.count + looks.count
    }
}

struct RegexCompiler {
    static let maxInstructions = 65536

    private var program = RegexProgram()
    private let names: [ExactString: Int]

    static func compile(_ node: RegexNode, captureCount: Int, names: [ExactString: Int]) throws -> RegexProgram {
        var compiler = RegexCompiler(names: names)
        compiler.program.captureCount = captureCount
        compiler.program.anchoredStart = startsAnchored(node)
        try compiler.emit(node, .forward)
        try compiler.append(.match)
        return compiler.program
    }

    private static func startsAnchored(_ node: RegexNode) -> Bool {
        switch node {
        case .anchor(.start): true
        case let .sequence(terms): terms.first.map(startsAnchored) ?? false
        default: false
        }
    }

    @discardableResult
    private mutating func append(_ instruction: RegexInstruction) throws -> Int {
        guard program.instructions.count < Self.maxInstructions else {
            throw CamlockError(.invalidSchema)
        }
        if case .split = instruction {
            program.splitCount += 1
        }
        program.instructions.append(instruction)
        return program.instructions.count - 1
    }

    private var next: Int {
        program.instructions.count
    }

    private mutating func emit(_ node: RegexNode, _ direction: RegexDirection) throws {
        switch node {
        case .empty: break
        case let .scalar(value): try append(.consume(.scalar(value), direction))
        case .any: try append(.consume(.any, direction))
        case let .set(set): try append(.consume(addSet(set), direction))
        case let .sequence(terms):
            for term in direction == .forward ? terms : terms.reversed() {
                try emit(term, direction)
            }
        case let .alternation(alternatives): try emitAlternation(alternatives, direction)
        case let .capture(body, index): try emitCapture(body, index: index, direction)
        case let .quantified(quantified): try emitQuantified(quantified, direction)
        case let .backreference(group): try append(.backreference(group, direction))
        case let .namedBackreference(name): try append(.backreference(names[name] ?? 0, direction))
        case let .anchor(anchor): try append(.anchor(anchor))
        case let .lookaround(body, ahead, negated): try emitLookaround(body, ahead: ahead, negated: negated)
        }
    }

    private mutating func addSet(_ set: ScalarSet) -> RegexScalarTest {
        program.sets.append(set)
        return .set(program.sets.count - 1)
    }

    private mutating func emitAlternation(_ alternatives: [RegexNode], _ direction: RegexDirection) throws {
        var jumps: [Int] = []
        for alternative in alternatives.dropLast() {
            let split = try append(.split(0, 0))
            try emit(alternative, direction)
            try jumps.append(append(.jump(0)))
            program.instructions[split] = .split(split + 1, next)
        }
        if let last = alternatives.last {
            try emit(last, direction)
        }
        for jump in jumps {
            program.instructions[jump] = .jump(next)
        }
    }

    private mutating func emitCapture(_ body: RegexNode, index: Int, _ direction: RegexDirection) throws {
        let start = 2 * (index - 1)
        try append(.save(direction == .forward ? start : start + 1))
        try emit(body, direction)
        try append(.save(direction == .forward ? start + 1 : start))
    }

    private mutating func emitQuantified(_ quantified: RegexQuantified, _ direction: RegexDirection) throws {
        let max = quantified.max ?? Int.max
        if max == 0 {
            return
        }
        if let test = singleTest(quantified.body) {
            program.repeats.append(RegexSingleRepeat(
                test: test, min: quantified.min, max: max, greedy: quantified.greedy, direction: direction,
            ))
            try append(.repeatSingle(program.repeats.count - 1))
            return
        }
        if quantified.min == 1, max == 1 {
            try emit(quantified.body, direction)
            return
        }
        try emitLoop(quantified, max: max, direction)
    }

    private mutating func singleTest(_ node: RegexNode) -> RegexScalarTest? {
        switch node {
        case let .scalar(value): .scalar(value)
        case .any: .any
        case let .set(set): addSet(set)
        default: nil
        }
    }

    private mutating func emitLoop(_ quantified: RegexQuantified, max: Int, _ direction: RegexDirection) throws {
        let loop = program.loops.count
        let counter = 2 * program.captureCount + 2 * loop
        program.loops.append(RegexLoop(
            min: 0, max: 0, greedy: false, counter: counter, start: counter + 1, head: 0, body: 0, exit: 0,
        ))
        try append(.loopEnter(loop))
        let head = try append(.loopHead(loop))
        let body = next
        try append(.save(counter + 1))
        if !quantified.captures.isEmpty {
            let captures = quantified.captures
            try append(.clear(2 * captures.lowerBound ..< 2 * captures.upperBound))
        }
        try emit(quantified.body, direction)
        try append(.loopTail(loop))
        program.loops[loop] = RegexLoop(
            min: quantified.min, max: max, greedy: quantified.greedy, counter: counter, start: counter + 1,
            head: head, body: body, exit: next,
        )
    }

    private mutating func emitLookaround(_ body: RegexNode, ahead: Bool, negated: Bool) throws {
        let look = program.looks.count
        program.looks.append(RegexLook(negated: negated, continuation: 0))
        try append(.lookaround(look))
        try emit(body, ahead ? .forward : .backward)
        try append(.lookaroundEnd)
        program.looks[look] = RegexLook(negated: negated, continuation: next)
    }
}
