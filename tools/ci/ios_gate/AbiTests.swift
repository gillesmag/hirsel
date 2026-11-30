import Foundation
import SimGateCore
@testable import SimGate
import XCTest

final class AbiTests: XCTestCase {
    func testWelcomeTarget() async throws {
        try await withRuntime { runtime in
            let session = try await open(runtime)
            // The kernel validates the Welcome against this slice before placing a call.
            let answer = try await call(session, Place.main.answer, 0)
            XCTAssertEqual(answer, 7)
            #if targetEnvironment(simulator)
            XCTAssertEqual(placeConfiguration.target, "aarch64-apple-ios-sim")
            #else
            XCTAssertEqual(placeConfiguration.target, "aarch64-apple-darwin")
            #endif
            await session.close()
        }
    }

    func testHostClose() async throws {
        try await withRuntime { runtime in
            var session = hirsel_session(), maximum: UInt64 = 0
            XCTAssertEqual(hirsel_embed_v2_dial(runtime.handle, &maximum, &session), HIRSEL_OK)
            XCTAssertGreaterThan(maximum, 0)
            XCTAssertEqual(hirsel_embed_v2_hangup(session), HIRSEL_OK)
            XCTAssertEqual(hirsel_embed_v2_hangup(session), HIRSEL_STOPPED)
        }
    }
}
