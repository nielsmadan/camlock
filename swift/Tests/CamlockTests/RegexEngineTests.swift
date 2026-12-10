@testable import Camlock
import os
import Testing

private final class ManualClock: Sendable {
    private let base = SuspendingClock().now
    private let offset = OSAllocatedUnfairLock(initialState: Duration.zero)
    private let increment: Duration

    init(increment: Duration = .zero) {
        self.increment = increment
    }

    func now() -> SuspendingClock.Instant {
        offset.withLock { value in
            defer { value += increment }
            return base + value
        }
    }

    func advance(by duration: Duration) {
        offset.withLock { $0 += duration }
    }
}

private extension ValidationBudget {
    convenience init(timeout: Duration, now: @escaping ValidationClock = { SuspendingClock().now }) {
        self.init(deadline: now() + timeout, now: now)
    }
}

private func generous() -> ValidationBudget {
    ValidationBudget(timeout: .seconds(30))
}

private func matches(_ pattern: String, _ text: String) throws -> Bool {
    try ECMARegex(pattern).matches(in: text, budget: generous())
}

private func expectInvalid(_ pattern: String) {
    #expect(throws: CamlockError(.invalidSchema), "\(pattern)") {
        try ECMARegex(pattern)
    }
}

struct RegexEngineTests {
    @Test func searchesLiteralsAnywhere() throws {
        #expect(try matches("abc", "xxabcxx"))
        #expect(try !matches("abd", "xxabcxx"))
        #expect(try matches("", ""))
        #expect(try matches("", "anything"))
        #expect(try matches("a\\.b", "a.b"))
        #expect(try !matches("a\\.b", "axb"))
        #expect(try matches("\\/\\-\\\"", "/-\""))
        #expect(try matches("a{,2}", "a{,2}"))
        #expect(try matches("x{", "x{"))
    }

    @Test func supportsAnchorsAndWordBoundaries() throws {
        #expect(try matches("^abc$", "abc"))
        #expect(try !matches("^abc$", "abcd"))
        #expect(try !matches("^abc$", "abc\n"))
        #expect(try matches("c$", "abc"))
        #expect(try !matches("^b", "ab"))
        #expect(try matches("\\bfoo\\b", "a foo b"))
        #expect(try !matches("\\bfoo\\b", "afoob"))
        #expect(try matches("\\Boo\\B", "afoob"))
        #expect(try !matches("\\Bfoo", "foo"))
        #expect(try matches("^\\b$", "") == false)
    }

    @Test func supportsCharacterClasses() throws {
        #expect(try matches("^[a-c]+$", "abcabc"))
        #expect(try !matches("^[a-c]+$", "abcd"))
        #expect(try matches("^[^a-c]+$", "xyz"))
        #expect(try !matches("^[^a-c]$", "b"))
        #expect(try matches("^[-a]+$", "-a-"))
        #expect(try matches("^[a-]+$", "-a-"))
        #expect(try matches("^[\\]\\\\]+$", "]\\"))
        #expect(try matches("^[\\b]$", "\u{8}"))
        #expect(try matches("^[\\d.]+$", "1.5"))
        #expect(try !matches("[]", "a"))
        #expect(try matches("^[^]$", "\n"))
        #expect(try matches("^[\\D]$", "x"))
        #expect(try !matches("^[\\D]$", "5"))
        #expect(try matches("^[\\x41-\\u005A]+$", "ABZ"))
    }

    @Test func supportsEscapedHyphenInClass() throws {
        #expect(try matches("^[\\-]$", "-"))
        #expect(try !matches("^[\\-]$", "\\"))
        #expect(try matches("^[a-z0-9\\-_]+$", "foo-bar"))
        #expect(try matches("^[\\w\\-]+$", "a-b"))
        #expect(try !matches("^[^\\-]$", "-"))
    }

    @Test func buildsLargeClassesQuickly() throws {
        let body = String((0 ..< 20000).map { Character(Unicode.Scalar(UInt32(0x4E00 + $0 * 2)) ?? "a") })
        #expect(try matches("^[" + body + "]$", "\u{4E00}"))
    }

    @Test func countsClassAtomsAgainstNodeCap() {
        expectInvalid("[" + String(repeating: "a", count: RegexParser.maxNodes + 1) + "]")
    }

    @Test func manyCapturesInLoopDoNotTimeOut() throws {
        let groups = String(repeating: "()", count: 3000)
        #expect(try matches("^(?:a|" + groups + ")*$", String(repeating: "a", count: 2000)))
    }

    @Test func supportsShorthandsAndDot() throws {
        #expect(try matches("^\\d+$", "0123456789"))
        #expect(try !matches("\\d", "\u{0663}"))
        #expect(try matches("^\\w+$", "a_Z9"))
        #expect(try !matches("\\w", "\u{E9}"))
        #expect(try matches("^\\s+$", " \t\n\r\u{0B}\u{0C}\u{A0}\u{2028}\u{3000}\u{FEFF}"))
        #expect(try matches("^\\D\\W\\S$", "a-x"))
        #expect(try !matches("\\S", " \n"))
        #expect(try matches("^.$", "\u{E9}"))
        for terminator in ["\n", "\r", "\u{2028}", "\u{2029}"] {
            #expect(try !matches("^.$", terminator))
        }
    }

    @Test func supportsUnicodePropertyEscapes() throws {
        #expect(try matches("^\\p{L}+$", "abc\u{E9}\u{4E2D}"))
        #expect(try !matches("\\p{L}", "123"))
        #expect(try matches("^\\p{Nd}+$", "12\u{0663}"))
        #expect(try matches("^\\P{L}+$", "123!"))
        #expect(try matches("^\\p{Lu}\\p{Ll}$", "Ab"))
        #expect(try matches("^\\p{gc=Lu}\\p{General_Category=Lowercase_Letter}$", "Ab"))
        #expect(try matches("^[\\p{L}\\p{Nd}]+$", "a1\u{E9}"))
        #expect(try matches("^[^\\p{L}]$", "1"))
        #expect(try matches("^\\p{ASCII}+$", "abc"))
        #expect(try !matches("\\p{ASCII}", "\u{E9}"))
        #expect(try matches("^\\p{White_Space}$", "\u{2003}"))
        #expect(try matches("^\\p{Alphabetic}$", "\u{E9}"))
        #expect(try matches("^\\p{Emoji}$", "\u{1F600}"))
        #expect(try matches("^\\p{Any}$", "\u{10FFFF}"))
        expectInvalid("\\p{Nope}")
        expectInvalid("\\p{Script=Latin}")
        expectInvalid("\\p{L")
        expectInvalid("\\p")
    }

    @Test func matchesAstralCodePointsAsSingleScalars() throws {
        #expect(try matches("^\\u{1F600}$", "\u{1F600}"))
        #expect(try matches("^\\uD83D\\uDE00$", "\u{1F600}"))
        #expect(try matches("^.$", "\u{1F600}"))
        #expect(try matches("^[\\u{1F600}-\\u{1F64F}]{2}$", "\u{1F600}\u{1F64F}"))
        #expect(try !matches("^[\\u{1F600}-\\u{1F64F}]$", "\u{1F650}"))
        #expect(try !matches("\\uD83D", "\u{1F600}"))
        #expect(try matches("^e\\u0301$", "e\u{301}"))
        #expect(try !matches("^\\u00E9$", "e\u{301}"))
    }

    @Test func supportsGreedyAndLazyQuantifiers() throws {
        #expect(try matches("^a*$", ""))
        #expect(try matches("^a+b?c{2}d{1,}e{1,2}$", "aacceee") == false)
        #expect(try matches("^a+b?c{2}d{1,}e{1,2}$", "aaccdee"))
        #expect(try matches("^a{2,3}?$", "aaa"))
        #expect(try !matches("^a{2,3}?$", "aaaa"))
        #expect(try matches("^(?:ab)+?$", "ababab"))
        #expect(try matches("^(?:ab){2}$", "abab"))
        #expect(try !matches("^(?:ab){2}$", "ababab"))
        #expect(try matches("^(?:ab){2,}$", "ababab"))
        #expect(try matches("^a*?b$", "aaab"))
        #expect(try matches("^(a+)\\1$", "aaaa"))
        #expect(try !matches("^(a+)\\1$", "aaa"))
        #expect(try matches("^(a+?)\\1b$", "aaaab"))
        #expect(try matches("^(?:a|ab)(?:c|bcd)(d*)$", "abcd"))
    }

    @Test func compilesLargeCountedRepeatsToCounters() throws {
        let single = try ECMARegex("a{1000000}")
        #expect(single.program.instructions.count < 8)
        let grouped = try ECMARegex("(?:ab){1000000}")
        #expect(grouped.program.instructions.count < 12)
        let nested = try ECMARegex("((a{1000}){1000}){1000}")
        #expect(nested.program.instructions.count < 24)
        #expect(try matches("^a{1000}$", String(repeating: "a", count: 1000)))
        #expect(try !matches("^a{1000}$", String(repeating: "a", count: 999)))
        #expect(try matches("^(?:ab){500}$", String(repeating: "ab", count: 500)))
        #expect(try !matches("^(?:ab){500}$", String(repeating: "ab", count: 501)))
    }

    @Test func emptyLoopsTerminate() throws {
        let budget = generous()
        let cases: [(String, String, Bool)] = [
            ("(a*)*", "b", true), ("^(a*)*$", "aaab", false), ("^(?:)*$", "", true), ("(?:)*x", "y", false),
            ("^(a*)+$", "aaa", true), ("^(?:a?)*b$", "aaaab", true), ("^(a|)*$", "aab", false),
            ("^(?:(?:)*)*$", "", true), ("^(?:){5,}$", "", true), ("^(?:a*?)*?$", "aa", true),
        ]
        for (pattern, text, expected) in cases {
            #expect(try ECMARegex(pattern).matches(in: text, budget: budget) == expected, "\(pattern)")
        }
        #expect(budget.steps < 100_000)
    }

    @Test func supportsGroupsAlternationAndBackreferences() throws {
        #expect(try matches("^(?:cat|dog)s?$", "dogs"))
        #expect(try !matches("^(?:cat|dog)$", "cow"))
        #expect(try matches("^(a|b)\\1$", "aa"))
        #expect(try !matches("^(a|b)\\1$", "ab"))
        #expect(try matches("^\\1(a)$", "a"))
        #expect(try matches("^(?<word>\\w+) \\k<word>$", "hey hey"))
        #expect(try !matches("^(?<word>\\w+) \\k<word>$", "hey you"))
        #expect(try matches("^(a)|\\1b$", "b"))
        #expect(try !matches("^(?:(a)|b)*\\1$", "aba"))
        #expect(try matches("^(?:(a)|b)*\\1$", "ab"))
        #expect(try matches("^(a)(b)(c)(d)(e)(f)(g)(h)(i)(j)\\10$", "abcdefghijj"))
    }

    @Test func supportsLookaroundAssertions() throws {
        #expect(try matches("a(?=b)", "ab"))
        #expect(try !matches("a(?=b)", "ac"))
        #expect(try matches("a(?!b)", "ac"))
        #expect(try !matches("a(?!b)", "ab"))
        #expect(try matches("(?<=a)b", "ab"))
        #expect(try !matches("(?<=a)b", "cb"))
        #expect(try matches("(?<!a)b", "cb"))
        #expect(try !matches("(?<!a)b", "ab"))
        #expect(try matches("(?<=^a+)b", "aaab"))
        #expect(try !matches("(?<=^a+)b", "acab"))
        #expect(try matches("(?<=^\\d{3})x", "123x"))
        #expect(try !matches("(?<=^\\d{3})x", "12x"))
        #expect(try matches("(?<=\\1(a))b", "aab"))
        #expect(try !matches("(?<=\\1(a))b", "ab"))
        #expect(try matches("(?=(a+))a*b\\1", "baaabac"))
        #expect(try !matches("^(?=(a+))a*b\\1$", "aaab"))
        #expect(try matches("^(?!(a)b)\\1a", "ac"))
        #expect(try matches("^(?=a(?<=^a))a$", "a"))
        #expect(try matches("(?<=^(?:ab)+)c", "ababc"))
        #expect(try !matches("(?<=^(?:ab)+)c", "abbc"))
        #expect(try matches("(?<=(a)(?=b)b)c\\1", "abca"))
        #expect(try matches("^(?:(?!ab).)*$", "aacb"))
        #expect(try !matches("^(?:(?!ab).)*$", "aabb"))
    }

    @Test(arguments: [
        "(", ")", "a)", "(?:a", "[a", "[", "a**", "*a", "+", "?", "a{2,1}", "\\", "(?<n>a)(?<n>b)", "\\k<x>",
        "\\k", "\\2(a)", "\\q", "\\a", "(?i)a", "(?", "(?<", "(?<>a)", "[z-a]", "\\u{110000}", "\\u{}", "\\xZZ",
        "\\x4", "\\u12", "[\\d-z]", "[a-\\d]", "^*", "$+", "\\b*", "(?=a)*", "(?<=a)?", "{2}", "x|{1,2}", "\\c1",
        "\\00", "[\\B]", "[\\1]", "[\\k]",
    ])
    func rejectsInvalidSyntax(pattern: String) {
        expectInvalid(pattern)
    }

    @Test func acceptsNestingUpToTheDepthCap() throws {
        let depth = RegexParser.maxDepth - 1
        let nested = [("(", ")", "a"), ("(?=", ")", "a"), ("(?<!", ")", "b"), ("(?:a|", ")*", "aaa")]
        for (open, close, text) in nested {
            let pattern = String(repeating: open, count: depth) + "a" + String(repeating: close, count: depth)
            #expect(try matches(pattern, text), "\(open)")
        }
    }

    @Test func rejectsOversizedPrograms() {
        expectInvalid(String(repeating: "a", count: RegexCompiler.maxInstructions + 1))
        let depth = RegexParser.maxDepth
        expectInvalid(String(repeating: "(", count: depth) + String(repeating: ")", count: depth))
        expectInvalid(String(repeating: "(", count: 100_000))
        expectInvalid(String(repeating: "(?:a|b|c|d)", count: 20000))
        expectInvalid(String(repeating: "(a)*", count: 10000))
    }

    @Test func catastrophicBacktrackingHitsTheBudgetPromptly() throws {
        let regex = try ECMARegex("(a+)+$")
        let clock = SuspendingClock()
        let start = clock.now
        let budget = ValidationBudget(timeout: .milliseconds(50))
        #expect(throws: CamlockError(.timeout)) {
            try regex.matches(in: String(repeating: "a", count: 40) + "!", budget: budget)
        }
        #expect(clock.now - start < .seconds(10))
    }

    @Test func injectedClockExpiresDeterministically() throws {
        let clock = ManualClock(increment: .milliseconds(1))
        let budget = ValidationBudget(timeout: .milliseconds(50), now: clock.now)
        #expect(throws: CamlockError(.timeout)) {
            try ECMARegex("(a+)+$").matches(in: "aaaaaaaaaaaaaaaaaaaaaaaaaaa!", budget: budget)
        }
        #expect(budget.steps >= 40 * RegexMachine.checkInterval)
        #expect(budget.steps <= 60 * RegexMachine.checkInterval)
    }

    @Test func stepsAccumulateAcrossShortCalls() throws {
        let regex = try ECMARegex("^[a-z]+$")
        let budget = generous()
        _ = try regex.matches(in: "abc", budget: budget)
        let single = budget.steps
        for _ in 0 ..< 99 {
            _ = try regex.matches(in: "abc", budget: budget)
        }
        #expect(single > 0)
        #expect(budget.steps == 100 * single)
    }

    @Test func sharedDeadlineExpiresAcrossShortCalls() throws {
        let clock = ManualClock()
        let regex = try ECMARegex("^[a-z]+$")
        let budget = ValidationBudget(timeout: .seconds(1), now: clock.now)
        for _ in 0 ..< 100 {
            #expect(try regex.matches(in: "abc", budget: budget))
        }
        clock.advance(by: .seconds(1))
        #expect(throws: CamlockError(.timeout)) {
            try regex.matches(in: "abc", budget: budget)
        }
        #expect(budget.deadline <= clock.now())
    }

    @Test func backtrackStackScalesWithInputButStaysCapped() throws {
        let long = String(repeating: "a", count: 300_000)
        #expect(try matches("^(?:a|b)*$", long))
        #expect(try matches("^(?:[a-z]+-)*[a-z]+$", String(repeating: "ab-", count: 100_000) + "c"))
        #expect(try matches("^(?:(a)|b)*$", long + "b"))
        #expect(throws: CamlockError(.timeout)) {
            try ECMARegex("^(?:a??){300000}$").matches(in: "", budget: generous())
        }
        #expect(try matches("^a*$", long))
        #expect(try matches("^[ab]*?$", long))
        #expect(try matches("^.*$", long))
    }

    @Test func cancellationThrowsCancellationError() async throws {
        let regex = try ECMARegex("(a+)+$")
        let cancelled = ValidationBudget(timeout: .seconds(30))
        cancelled.cancellation.cancel()
        #expect(throws: CancellationError.self) {
            try regex.matches(in: "abc", budget: cancelled)
        }
        let task = Task {
            try regex.matches(
                in: String(repeating: "a", count: 40) + "!",
                budget: ValidationBudget(timeout: .seconds(30)),
            )
        }
        task.cancel()
        await #expect(throws: CancellationError.self) {
            try await task.value
        }
    }
}
