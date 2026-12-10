import Darwin
import Foundation
import os

struct RecordedRequest: Sendable {
    let method: String
    let target: String
    let headers: [String: String]
    let body: Data

    func header(_ name: String) -> String? {
        headers[name.lowercased()]
    }
}

struct LoopbackConnection: Sendable {
    let descriptor: Int32

    @discardableResult
    func write(_ data: Data) -> Bool {
        data.withUnsafeBytes { buffer in
            var offset = 0
            while offset < buffer.count {
                let written = Darwin.write(descriptor, buffer.baseAddress! + offset, buffer.count - offset)
                if written < 0, errno == EINTR {
                    continue
                }
                if written <= 0 {
                    return false
                }
                offset += written
            }
            return true
        }
    }

    @discardableResult
    func write(_ text: String) -> Bool {
        write(Data(text.utf8))
    }

    @discardableResult
    func respond(
        status: String, headers: [(String, String)] = [], body: Data = Data(), contentLength: Int? = nil,
    ) -> Bool {
        var head = "HTTP/1.1 \(status)\r\nConnection: close\r\nContent-Length: \(contentLength ?? body.count)\r\n"
        for (name, value) in headers {
            head += "\(name): \(value)\r\n"
        }
        return write(Data((head + "\r\n").utf8) + body)
    }
}

enum LoopbackError: Error {
    case socket(String)
}

final class LoopbackHTTPServer: Sendable {
    let port: UInt16
    private let listener: Int32
    private let stopped = OSAllocatedUnfairLock(initialState: false)
    private let closed = DispatchSemaphore(value: 0)
    private let recorded = OSAllocatedUnfairLock(initialState: [RecordedRequest]())
    private let handler: @Sendable (RecordedRequest, LoopbackConnection) -> Void

    init(handler: @escaping @Sendable (RecordedRequest, LoopbackConnection) -> Void) throws {
        self.handler = handler
        let listener = socket(AF_INET, SOCK_STREAM, 0)
        self.listener = listener
        guard listener >= 0 else {
            throw LoopbackError.socket("socket")
        }
        var reuse: Int32 = 1
        setsockopt(listener, SOL_SOCKET, SO_REUSEADDR, &reuse, socklen_t(MemoryLayout<Int32>.size))
        var address = sockaddr_in()
        address.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        address.sin_family = sa_family_t(AF_INET)
        address.sin_port = 0
        address.sin_addr.s_addr = inet_addr("127.0.0.1")
        let length = socklen_t(MemoryLayout<sockaddr_in>.size)
        let bound = withUnsafePointer(to: &address) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { bind(listener, $0, length) }
        }
        guard bound == 0, listen(listener, 16) == 0 else {
            close(listener)
            throw LoopbackError.socket("bind")
        }
        var assigned = sockaddr_in()
        var assignedLength = length
        _ = withUnsafeMutablePointer(to: &assigned) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { getsockname(listener, $0, &assignedLength) }
        }
        port = UInt16(bigEndian: assigned.sin_port)
        let stopped = stopped
        let closed = closed
        let thread = Thread { [weak self] in
            while !stopped.withLock({ $0 }) {
                var pending = pollfd(fd: listener, events: Int16(POLLIN), revents: 0)
                guard poll(&pending, 1, 50) != 0 else {
                    continue
                }
                let client = accept(listener, nil, nil)
                if client < 0 {
                    if errno == EINTR || errno == ECONNABORTED || errno == EAGAIN {
                        continue
                    }
                    break
                }
                guard let server = self else {
                    close(client)
                    break
                }
                server.accepted(client)
            }
            close(listener)
            closed.signal()
        }
        thread.start()
    }

    deinit {
        stopped.withLock { $0 = true }
    }

    var url: URL {
        URL(string: "http://127.0.0.1:\(port)")!
    }

    func url(_ path: String) -> URL {
        URL(string: "http://127.0.0.1:\(port)\(path)")!
    }

    var requests: [RecordedRequest] {
        recorded.withLock { $0 }
    }

    func stop() {
        stopped.withLock { $0 = true }
        closed.wait()
        closed.signal()
    }

    private func accepted(_ client: Int32) {
        var noSigPipe: Int32 = 1
        setsockopt(client, SOL_SOCKET, SO_NOSIGPIPE, &noSigPipe, socklen_t(MemoryLayout<Int32>.size))
        var receiveTimeout = timeval(tv_sec: 10, tv_usec: 0)
        setsockopt(client, SOL_SOCKET, SO_RCVTIMEO, &receiveTimeout, socklen_t(MemoryLayout<timeval>.size))
        let thread = Thread { [self] in serve(client) }
        thread.start()
    }

    private func serve(_ client: Int32) {
        defer { close(client) }
        guard let request = readRequest(client) else {
            return
        }
        recorded.withLock { $0.append(request) }
        handler(request, LoopbackConnection(descriptor: client))
    }

    private func readRequest(_ client: Int32) -> RecordedRequest? {
        var buffer = Data()
        let separator = Data("\r\n\r\n".utf8)
        var chunk = [UInt8](repeating: 0, count: 65536)
        while buffer.range(of: separator) == nil {
            let count = read(client, &chunk, chunk.count)
            if count < 0, errno == EINTR {
                continue
            }
            guard count > 0 else {
                return nil
            }
            buffer.append(contentsOf: chunk[0 ..< count])
        }
        guard let end = buffer.range(of: separator),
              let head = String(data: buffer[..<end.lowerBound], encoding: .utf8)
        else {
            return nil
        }
        let lines = head.components(separatedBy: "\r\n")
        let requestLine = lines[0].split(separator: " ")
        guard requestLine.count == 3 else {
            return nil
        }
        var headers: [String: String] = [:]
        for line in lines.dropFirst() {
            guard let colon = line.firstIndex(of: ":") else {
                continue
            }
            let name = line[..<colon].lowercased()
            let value = line[line.index(after: colon)...].trimmingCharacters(in: .whitespaces)
            headers[name] = headers[name].map { "\($0), \(value)" } ?? value
        }
        var body = Data(buffer[end.upperBound...])
        let expected = headers["content-length"].flatMap(Int.init) ?? 0
        while body.count < expected {
            let count = read(client, &chunk, min(chunk.count, expected - body.count))
            if count < 0, errno == EINTR {
                continue
            }
            guard count > 0 else {
                return nil
            }
            body.append(contentsOf: chunk[0 ..< count])
        }
        return RecordedRequest(
            method: String(requestLine[0]), target: String(requestLine[1]), headers: headers, body: body,
        )
    }
}

func waitUntil(timeout: Duration = .seconds(10), _ condition: @Sendable () -> Bool) async throws {
    let clock = ContinuousClock()
    let deadline = clock.now + timeout
    while !condition() {
        guard clock.now < deadline else {
            return
        }
        try await Task.sleep(for: .milliseconds(10))
    }
}
