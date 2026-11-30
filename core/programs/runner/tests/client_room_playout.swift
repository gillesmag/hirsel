import Foundation

// The remote Swift corpus and the embedded XCTest both replay client-room-playout.json.
struct PlayoutCase: Decodable {
    let name: String
    let arrivals: [[UInt32]]
    let samples: [[Double]]
    let rate: UInt32
    let minDelayUs: UInt32
    let leave: Bool

    func replay(arrive: (UInt8, UInt64) throws -> Void,
                sample: (UInt64) throws -> (Data, Data, Double, UInt64, Bool)?,
                depart: () throws -> Void) throws {
        var pos = 0
        for row in samples {
            while pos < arrivals.count && Double(arrivals[pos][1]) <= row[0] {
                try arrive(UInt8(arrivals[pos][0]), UInt64(arrivals[pos][1]))
                pos += 1
            }
            let before = UInt8(row[1]), after = UInt8(row[2])
            guard let (a, b, fraction, pastUs, stale) = try sample(UInt64(row[0])),
                  a == Data([before, 255 - before]), b == Data([after, 255 - after]),
                  fraction == row[3], pastUs == UInt64(row[4]), stale == (row[5] == 1) else { throw Mismatch(trace: name) }
        }
        if leave {
            try depart()
            if try sample(0) != nil { throw Mismatch(trace: name) }
        }
    }

    struct Mismatch: Error { let trace: String }
}
