import Foundation
import HirselCore
import HirselLive
import os

public enum EmbedError: Error, Sendable {
    case status(UInt32, String)
}

private func withBytes<Value>(_ data: Data, _ body: (hirsel_bytes) throws -> Value) rethrows -> Value {
    return try data.withUnsafeBytes { bytes in
        try body(hirsel_bytes(ptr: bytes.bindMemory(to: UInt8.self).baseAddress, len: bytes.count))
    }
}

public struct EmbedSettings: Sendable {
    /// Bytes for all local pipes, including the dial inbox and terminal reserve.
    public var client_bytes: UInt64 = 67_108_864
    /// Milliseconds allowed for Place startup. Must be positive.
    public var start_timeout_ms: UInt32 = 10_000
    public init() {}
}

public final class EmbeddedPlace: Sendable {
    let handle: hirsel_runtime
    private let configuration: PlaceConfiguration
    /// True once `stop()` has ended this generation; `deinit` stops only a running one.
    private let ended = OSAllocatedUnfairLock(initialState: false)

    private init(_ runtime: hirsel_runtime, _ nPlace: UInt64) {
        handle = runtime
        let image = embeddedImage()
        configuration = PlaceConfiguration(digest: image.digest, target: image.target,
                                            allowance: nPlace, entries: placeConfiguration.entries)
    }

    public static func start(grants: String, nPlace: UInt64? = nil,
                             settings: EmbedSettings = EmbedSettings()) throws -> EmbeddedPlace {
        let nPlace = nPlace ?? embeddedImage().allowance
        let digest = embeddedImage().digest
        let files = FileManager.default
        let support = try files.url(for: .applicationSupportDirectory, in: .userDomainMask,
                                    appropriateFor: nil, create: true)
            .appendingPathComponent("Hirsel", isDirectory: true)
            .appendingPathComponent(embedPackage, isDirectory: true)
        let caches = try files.url(for: .cachesDirectory, in: .userDomainMask,
                                   appropriateFor: nil, create: true)
            .appendingPathComponent("Hirsel", isDirectory: true)
            .appendingPathComponent(embedPackage, isDirectory: true)
        let store = support.appendingPathComponent("store", isDirectory: true)
        let dirs = [
            ("config", support.appendingPathComponent("config", isDirectory: true)),
            ("cache", caches),
            ("data", support.appendingPathComponent("data", isDirectory: true)),
            ("state", support.appendingPathComponent("state", isDirectory: true)),
        ]
        for (_, dir) in dirs {
            try files.createDirectory(at: dir, withIntermediateDirectories: true)
        }
        try files.createDirectory(at: store, withIntermediateDirectories: true)
        let bases = Data(dirs.map { "\($0.0)=\($0.1.path)\n" }.joined().utf8)

        var handle = hirsel_runtime()
        var diagnostic = Data(count: 8192)
        var used = 0
        let status = diagnostic.withUnsafeMutableBytes { (bytes: UnsafeMutableRawBufferPointer) in
            var reason = hirsel_buffer(ptr: bytes.bindMemory(to: UInt8.self).baseAddress, cap: bytes.count, len: 0)
            defer { used = reason.len }
            return withBytes(manifest_fp) { fingerprint in
                withBytes(digest) { digest in
                    withBytes(Data(grants.utf8)) { grants in
                        withBytes(bases) { bases in
                            withBytes(Data(store.path.utf8)) { store in
                                var config = hirsel_embed_config(size: UInt32(MemoryLayout<hirsel_embed_config>.size),
                                    abi: UInt32(HIRSEL_EMBED_ABI), manifest_fp: fingerprint, digest: digest,
                                    n_place: nPlace, client_bytes: settings.client_bytes,
                                    start_timeout_ms: settings.start_timeout_ms, grants: grants, dir_bases: bases,
                                    store_dir: store, exec_helper: hirsel_bytes())
                                return hirsel_embed_v3_start(&config, &handle, &reason)
                            }
                        }
                    }
                }
            }
        }
        guard status == HIRSEL_OK else {
            let detail = used > diagnostic.count ? "Startup diagnostic requires \(used) bytes" :
                String(decoding: diagnostic.prefix(used), as: UTF8.self)
            throw EmbedError.status(status.rawValue, detail)
        }
        return EmbeddedPlace(handle, nPlace)
    }

    public func session(credential: @escaping @Sendable () async throws -> Data? = { nil }) -> RemoteSession {
        RemoteSession(place: configuration, credential: credential) { [self] token, opened, failed in
            try LocalTransport(handle, token: token, opened: opened, failed: failed)
        }
    }

    @discardableResult public func stop() throws -> Data {
        var data = Data(count: 8)
        while true {
            var used = 0
            let status = data.withUnsafeMutableBytes { (bytes: UnsafeMutableRawBufferPointer) in
                var end = hirsel_buffer(ptr: bytes.bindMemory(to: UInt8.self).baseAddress, cap: bytes.count, len: 0)
                let status = hirsel_embed_v3_stop(handle, &end)
                used = end.len
                return status
            }
            if status == HIRSEL_TOO_SMALL { data = Data(count: used); continue }
            guard status == HIRSEL_OK else { throw EmbedError.status(status.rawValue, "stop") }
            ended.withLock { $0 = true }
            return data.prefix(used)
        }
    }

    deinit {
        guard !ended.withLock({ $0 }) else { return }
        do { try stop() } catch { preconditionFailure("releasing a running EmbeddedPlace failed to stop it: \(error)") }
    }
}
