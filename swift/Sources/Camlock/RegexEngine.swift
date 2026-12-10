struct ECMARegex: Sendable {
    let program: RegexProgram

    init(_ pattern: String) throws {
        var parser = RegexParser(pattern)
        let node = try parser.parse()
        program = try RegexCompiler.compile(node, captureCount: parser.captureCount, names: parser.names)
    }

    func matches(in text: String, budget: ValidationBudget) throws -> Bool {
        try matches(in: Array(text.unicodeScalars), budget: budget)
    }

    func matches(in scalars: [Unicode.Scalar], budget: ValidationBudget) throws -> Bool {
        try budget.check()
        var machine = RegexMachine(program: program, input: scalars, budget: budget)
        defer { budget.record(steps: machine.pendingSteps) }
        let lastStart = program.anchoredStart ? 0 : scalars.count
        return try (0 ... lastStart).contains { try machine.run(at: $0) }
    }
}

private enum FrameKind {
    case branch
    case lookaround
    case greedy
    case lazy
}

private struct Frame {
    let kind: FrameKind
    let pc: Int
    let pos: Int
    let aux: Int
    let undo: Int
    let generation: Int
}

private struct UndoEntry {
    let register: Int
    let value: Int
}

private enum Outcome {
    case proceed
    case fail
    case match
}

struct RegexMachine {
    static let minFrames = 256_000
    static let maxFrames = 1 << 21
    static let minUndo = 4_194_304
    static let maxUndo = 1 << 23
    static let checkInterval = 256

    private let program: RegexProgram
    private let input: [Unicode.Scalar]
    private let budget: ValidationBudget
    private let frameLimit: Int
    private let undoLimit: Int
    private let initialRegisters: [Int]
    private var registers: [Int]
    private var stamps: [Int]
    private var undo: [UndoEntry] = []
    private var frames: [Frame] = []
    private var barriers: [Int] = []
    private var generation = 0
    private var pc = 0
    private var pos = 0
    private(set) var pendingSteps = 0

    init(program: RegexProgram, input: [Unicode.Scalar], budget: ValidationBudget) {
        self.program = program
        self.input = input
        self.budget = budget
        // Linear matches keep one frame per branch site per scalar; only growth beyond that is pathological.
        frameLimit = min(Self.maxFrames, max(Self.minFrames, (input.count + 1) * max(1, program.branchSites)))
        undoLimit = min(Self.maxUndo, max(Self.minUndo, 4 * frameLimit))
        var initial = [Int](repeating: 0, count: program.registerCount)
        for slot in 0 ..< 2 * program.captureCount {
            initial[slot] = -1
        }
        initialRegisters = initial
        registers = initial
        stamps = [Int](repeating: 0, count: initial.count)
    }

    mutating func run(at start: Int) throws -> Bool {
        registers = initialRegisters
        undo.removeAll(keepingCapacity: true)
        frames.removeAll(keepingCapacity: true)
        barriers.removeAll(keepingCapacity: true)
        pc = 0
        pos = start
        while true {
            try tick()
            switch try execute() {
            case .proceed: continue
            case .match: return true
            case .fail:
                guard try backtrack() else {
                    return false
                }
            }
        }
    }

    private mutating func tick(_ count: Int = 1) throws {
        pendingSteps += count
        if pendingSteps >= Self.checkInterval {
            let steps = pendingSteps
            pendingSteps = 0
            try budget.consume(steps: steps)
        }
    }

    private mutating func execute() throws -> Outcome {
        switch program.instructions[pc] {
        case let .consume(test, direction): return consume(test, direction)
        case let .repeatSingle(index): return try repeatSingle(program.repeats[index])
        case let .split(primary, secondary):
            try push(.branch, pc: secondary, pos: pos)
            pc = primary
        case let .jump(target): pc = target
        case let .save(register):
            try write(register, pos)
            pc += 1
        case let .clear(slots):
            try tick(slots.count)
            for slot in slots where registers[slot] != -1 {
                try write(slot, -1)
            }
            pc += 1
        case let .loopEnter(loop):
            try write(program.loops[loop].counter, 0)
            pc += 1
        case let .loopHead(loop): try loopHead(program.loops[loop])
        case let .loopTail(loop): return try loopTail(program.loops[loop])
        case let .anchor(anchor): return advance(if: anchorHolds(anchor))
        case let .backreference(group, direction): return try backreference(group, direction)
        case let .lookaround(look): try enterLookaround(program.looks[look])
        case .lookaroundEnd: return finishLookaround()
        case .match: return .match
        }
        return .proceed
    }

    private mutating func advance(if holds: Bool) -> Outcome {
        guard holds else {
            return .fail
        }
        pc += 1
        return .proceed
    }

    private func index(_ direction: RegexDirection, at position: Int) -> Int? {
        switch direction {
        case .forward: position < input.count ? position : nil
        case .backward: position > 0 ? position - 1 : nil
        }
    }

    private func step(_ direction: RegexDirection) -> Int {
        direction == .forward ? 1 : -1
    }

    private func test(_ test: RegexScalarTest, _ direction: RegexDirection, at position: Int) -> Bool {
        guard let index = index(direction, at: position) else {
            return false
        }
        let value = input[index].value
        switch test {
        case let .scalar(expected): return value == expected
        case .any: return !isRegexLineTerminator(value)
        case let .set(set): return program.sets[set].contains(value)
        }
    }

    private mutating func consume(_ scalarTest: RegexScalarTest, _ direction: RegexDirection) -> Outcome {
        guard test(scalarTest, direction, at: pos) else {
            return .fail
        }
        pos += step(direction)
        pc += 1
        return .proceed
    }

    private mutating func repeatSingle(_ repeated: RegexSingleRepeat) throws -> Outcome {
        let step = step(repeated.direction)
        let limit = repeated.greedy ? repeated.max : repeated.min
        var cursor = pos
        var count = 0
        while count < limit, test(repeated.test, repeated.direction, at: cursor) {
            cursor += step
            count += 1
            try tick()
        }
        guard count >= repeated.min else {
            return .fail
        }
        if repeated.greedy, count > repeated.min {
            try push(.greedy, pc: pc, pos: cursor - step, aux: pos + step * repeated.min)
        } else if !repeated.greedy, count < repeated.max {
            try push(.lazy, pc: pc, pos: cursor, aux: count)
        }
        pos = cursor
        pc += 1
        return .proceed
    }

    private mutating func loopHead(_ loop: RegexLoop) throws {
        let count = registers[loop.counter]
        if count < loop.min {
            pc = loop.body
        } else if count < loop.max {
            try push(.branch, pc: loop.greedy ? loop.exit : loop.body, pos: pos)
            pc = loop.greedy ? loop.body : loop.exit
        } else {
            pc = loop.exit
        }
    }

    private mutating func loopTail(_ loop: RegexLoop) throws -> Outcome {
        let count = registers[loop.counter]
        if pos == registers[loop.start], count >= loop.min {
            return .fail
        }
        try write(loop.counter, count + 1)
        pc = loop.head
        return .proceed
    }

    private func anchorHolds(_ anchor: RegexAnchor) -> Bool {
        switch anchor {
        case .start: return pos == 0
        case .end: return pos == input.count
        case .wordBoundary, .notWordBoundary:
            let before = pos > 0 && isRegexWordScalar(input[pos - 1].value)
            let after = pos < input.count && isRegexWordScalar(input[pos].value)
            return (before != after) == (anchor == .wordBoundary)
        }
    }

    private mutating func backreference(_ group: Int, _ direction: RegexDirection) throws -> Outcome {
        let start = registers[2 * (group - 1)]
        let end = registers[2 * (group - 1) + 1]
        guard start >= 0, end >= start else {
            pc += 1
            return .proceed
        }
        let length = end - start
        let from = direction == .forward ? pos : pos - length
        guard from >= 0, from + length <= input.count,
              input[from ..< from + length].elementsEqual(input[start ..< end])
        else {
            return .fail
        }
        try tick(length)
        pos = direction == .forward ? pos + length : from
        pc += 1
        return .proceed
    }

    private mutating func enterLookaround(_ look: RegexLook) throws {
        try push(.lookaround, pc: look.continuation, pos: pos, aux: look.negated ? 1 : 0)
        barriers.append(frames.count - 1)
        pc += 1
    }

    private mutating func finishLookaround() -> Outcome {
        let index = barriers.removeLast()
        let barrier = frames[index]
        frames.removeSubrange(index...)
        if barrier.aux == 1 {
            unwind(to: barrier.undo)
            return .fail
        }
        pos = barrier.pos
        pc = barrier.pc
        return .proceed
    }

    private mutating func push(_ kind: FrameKind, pc target: Int, pos position: Int, aux: Int = 0) throws {
        guard frames.count < frameLimit else {
            throw CamlockError(.timeout)
        }
        generation += 1
        frames.append(Frame(
            kind: kind, pc: target, pos: position, aux: aux, undo: undo.count, generation: generation,
        ))
    }

    private mutating func write(_ register: Int, _ value: Int) throws {
        let current = frames.last?.generation ?? 0
        if stamps[register] != current {
            guard undo.count < undoLimit else {
                throw CamlockError(.timeout)
            }
            undo.append(UndoEntry(register: register, value: registers[register]))
            stamps[register] = current
        }
        registers[register] = value
    }

    private mutating func unwind(to height: Int) {
        while undo.count > height {
            let entry = undo.removeLast()
            registers[entry.register] = entry.value
        }
    }

    private mutating func backtrack() throws -> Bool {
        while let frame = frames.popLast() {
            try tick()
            unwind(to: frame.undo)
            if try resume(frame) {
                return true
            }
        }
        return false
    }

    private mutating func resume(_ frame: Frame) throws -> Bool {
        switch frame.kind {
        case .branch:
            pc = frame.pc
            pos = frame.pos
            return true
        case .lookaround:
            barriers.removeLast()
            guard frame.aux == 1 else {
                return false
            }
            pc = frame.pc
            pos = frame.pos
            return true
        case .greedy: return try resumeGreedy(frame)
        case .lazy: return try resumeLazy(frame)
        }
    }

    private func repeated(at instruction: Int) -> RegexSingleRepeat {
        guard case let .repeatSingle(index) = program.instructions[instruction] else {
            preconditionFailure("repeat frames point at repeat instructions")
        }
        return program.repeats[index]
    }

    private mutating func resumeGreedy(_ frame: Frame) throws -> Bool {
        if frame.pos != frame.aux {
            let step = step(repeated(at: frame.pc).direction)
            try push(.greedy, pc: frame.pc, pos: frame.pos - step, aux: frame.aux)
        }
        pos = frame.pos
        pc = frame.pc + 1
        return true
    }

    private mutating func resumeLazy(_ frame: Frame) throws -> Bool {
        let repeated = repeated(at: frame.pc)
        guard test(repeated.test, repeated.direction, at: frame.pos) else {
            return false
        }
        let position = frame.pos + step(repeated.direction)
        if frame.aux + 1 < repeated.max {
            try push(.lazy, pc: frame.pc, pos: position, aux: frame.aux + 1)
        }
        pos = position
        pc = frame.pc + 1
        return true
    }
}
