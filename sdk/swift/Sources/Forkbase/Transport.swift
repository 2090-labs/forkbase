import Foundation
#if canImport(FoundationNetworking)
import FoundationNetworking
#endif

/// A failed call: the HTTP status, and the server's `code` and `message` (`{"code", "message"}`, or Supabase's
/// `{"error", "message"}`). `body` is everything the server answered.
public struct ForkbaseError: Error, Sendable, LocalizedError, CustomStringConvertible {
    public let status: Int
    public let code: String
    public let message: String
    public let body: JSONValue?

    public init(status: Int, code: String, message: String, body: JSONValue? = nil) {
        self.status = status
        self.code = code
        self.message = message
        self.body = body
    }

    public var errorDescription: String? { message }
    public var description: String { "ForkbaseError(\(status) \(code)): \(message)" }

    /// The error a non-2xx answer means.
    static func from(method: String, path: String, status: Int, body: JSONValue?) -> ForkbaseError {
        let b = body ?? .null
        let code = b["code"].stringValue ?? b["error"].stringValue ?? "error"
        let said = b["message"].stringValue ?? b["error_description"].stringValue ?? b.stringValue ?? ""
        let message = "\(method) \(path): \(status) \(said)".trimmingCharacters(in: .whitespaces)
        return ForkbaseError(status: status, code: code, message: message, body: body)
    }
}

/// How the client reaches the server. The default is `URLSessionTransport`; tests (and apps with their own HTTP
/// stack) pass their own.
public protocol HTTPTransport: Sendable {
    /// The whole answer.
    func data(for request: URLRequest) async throws -> (Data, HTTPURLResponse)
    /// The answer as it comes, one line at a time (without the line break), for server-sent events.
    func lines(for request: URLRequest) async throws -> (HTTPURLResponse, AsyncThrowingStream<String, Error>)
}

/// `URLSession` as the transport.
public struct URLSessionTransport: HTTPTransport {
    public let session: URLSession

    public init(session: URLSession = .shared) {
        self.session = session
    }

    public func data(for request: URLRequest) async throws -> (Data, HTTPURLResponse) {
        #if canImport(FoundationNetworking)
        let (data, res): (Data, URLResponse) = try await withCheckedThrowingContinuation { cont in
            session.dataTask(with: request) { d, r, e in
                if let e { cont.resume(throwing: e) } else { cont.resume(returning: (d ?? Data(), r!)) }
            }.resume()
        }
        #else
        let (data, res) = try await session.data(for: request)
        #endif
        guard let http = res as? HTTPURLResponse else { throw URLError(.badServerResponse) }
        return (data, http)
    }

    public func lines(for request: URLRequest) async throws -> (HTTPURLResponse, AsyncThrowingStream<String, Error>) {
        #if canImport(FoundationNetworking)
        // no streaming bytes here: read the whole answer, then hand out its lines
        let (data, http) = try await self.data(for: request)
        let text = String(decoding: data, as: UTF8.self)
        return (http, AsyncThrowingStream { cont in
            for line in splitLines(text) { cont.yield(line) }
            cont.finish()
        })
        #else
        let (bytes, res) = try await session.bytes(for: request)
        guard let http = res as? HTTPURLResponse else { throw URLError(.badServerResponse) }
        // `bytes.lines` drops empty lines, which end events in SSE: split by hand
        let stream = AsyncThrowingStream<String, Error> { cont in
            let task = Task {
                var buf: [UInt8] = []
                do {
                    for try await byte in bytes {
                        if byte == 0x0A {
                            if buf.last == 0x0D { buf.removeLast() }
                            cont.yield(String(decoding: buf, as: UTF8.self))
                            buf.removeAll(keepingCapacity: true)
                        } else {
                            buf.append(byte)
                        }
                    }
                    if !buf.isEmpty { cont.yield(String(decoding: buf, as: UTF8.self)) }
                    cont.finish()
                } catch {
                    cont.finish(throwing: error)
                }
            }
            cont.onTermination = { _ in task.cancel() }
        }
        return (http, stream)
        #endif
    }
}

/// `text` split at line breaks (`\n` or `\r\n`), keeping empty lines.
func splitLines(_ text: String) -> [String] {
    var lines = text.components(separatedBy: "\n").map { $0.hasSuffix("\r") ? String($0.dropLast()) : $0 }
    if lines.last == "" { lines.removeLast() }
    return lines
}

/// One server-sent event: its name (`message` when the server gave none) and its data, as JSON when it parses.
struct SSEEvent: Sendable {
    let name: String
    let data: JSONValue
}

/// Reads server-sent events from lines: `event:` and `data:` fields, each event ended by an empty line.
func sseEvents(_ lines: AsyncThrowingStream<String, Error>) -> AsyncThrowingStream<SSEEvent, Error> {
    AsyncThrowingStream { cont in
        let task = Task {
            var name = "message"
            var data = ""
            func flush() {
                if !data.isEmpty {
                    let parsed = (try? JSONDecoder().decode(JSONValue.self, from: Data(data.utf8))) ?? .string(data)
                    cont.yield(SSEEvent(name: name, data: parsed))
                }
                name = "message"
                data = ""
            }
            do {
                for try await line in lines {
                    if line.isEmpty {
                        flush()
                    } else if line.hasPrefix(":") {
                        continue // a comment (keep-alive)
                    } else if line.hasPrefix("event:") {
                        name = line.dropFirst(6).trimmingCharacters(in: .whitespaces)
                    } else if line.hasPrefix("data:") {
                        var v = line.dropFirst(5)
                        if v.first == " " { v = v.dropFirst() }
                        data += data.isEmpty ? String(v) : "\n" + v
                    }
                }
                flush()
                cont.finish()
            } catch {
                cont.finish(throwing: error)
            }
        }
        cont.onTermination = { _ in task.cancel() }
    }
}
