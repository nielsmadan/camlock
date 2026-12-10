import os

typealias ValidationClock = @Sendable () -> SuspendingClock.Instant

final class ValidationCancellation: Sendable {
    private let state = OSAllocatedUnfairLock(initialState: false)

    init() {}

    var isCancelled: Bool {
        state.withLock { $0 }
    }

    func cancel() {
        state.withLock { $0 = true }
    }
}

final class ValidationBudget {
    let deadline: SuspendingClock.Instant
    let cancellation: ValidationCancellation
    private let now: ValidationClock
    private(set) var steps = 0

    init(
        deadline: SuspendingClock.Instant,
        cancellation: ValidationCancellation = ValidationCancellation(),
        now: @escaping ValidationClock = { SuspendingClock().now },
    ) {
        self.deadline = deadline
        self.cancellation = cancellation
        self.now = now
    }

    func check() throws {
        if cancellation.isCancelled || Task.isCancelled {
            throw CancellationError()
        }
        if now() >= deadline {
            throw CamlockError(.timeout)
        }
    }

    func record(steps count: Int) {
        steps = steps.addingReportingOverflow(count).overflow ? Int.max : steps + count
    }

    func consume(steps count: Int) throws {
        record(steps: count)
        try check()
    }
}
