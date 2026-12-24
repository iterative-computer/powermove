// The Secure Enclave from Rust (enclave.rs). CryptoKit is the only public way to a key there that needs no Keychain item:
// it hands back the key wrapped, readable by this Mac's Enclave alone.
import CryptoKit
import Foundation
import LocalAuthentication

private let done: Int32 = 0, refused: Int32 = 1, unavailable: Int32 = 2, gone: Int32 = 3

/// `asks`: signing takes Touch ID or the Mac's password.
private func access(_ asks: Bool) -> SecAccessControl? {
    SecAccessControlCreateWithFlags(nil, kSecAttrAccessibleWhenUnlockedThisDeviceOnly, asks ? [.privateKeyUsage, .userPresence] : .privateKeyUsage, nil)
}

/// Makes a key: its wrapped form into `wrapped` (`capacity` bytes, `length` used) and its public point into `point` (65).
@_cdecl("pm_enclave_make")
public func make(_ asks: Bool, _ wrapped: UnsafeMutablePointer<UInt8>, _ capacity: Int, _ length: UnsafeMutablePointer<Int>, _ point: UnsafeMutablePointer<UInt8>) -> Int32 {
    guard SecureEnclave.isAvailable, let access = access(asks),
          let key = try? SecureEnclave.P256.Signing.PrivateKey(compactRepresentable: false, accessControl: access),
          key.dataRepresentation.count <= capacity, key.publicKey.x963Representation.count == 65 else { return unavailable }
    key.dataRepresentation.copyBytes(to: wrapped, count: key.dataRepresentation.count)
    length.pointee = key.dataRepresentation.count
    key.publicKey.x963Representation.copyBytes(to: point, count: 65)
    return done
}

/// The public point of a wrapped key.
@_cdecl("pm_enclave_public")
public func point(_ wrapped: UnsafePointer<UInt8>, _ length: Int, _ point: UnsafeMutablePointer<UInt8>) -> Int32 {
    guard SecureEnclave.isAvailable else { return unavailable }
    guard let key = try? SecureEnclave.P256.Signing.PrivateKey(dataRepresentation: Data(bytes: wrapped, count: length)),
          key.publicKey.x963Representation.count == 65 else { return gone }
    key.publicKey.x963Representation.copyBytes(to: point, count: 65)
    return done
}

/// Asks the person if `asks`, then signs `message` into `signature` (64 bytes). Blocks: never on the main thread.
@_cdecl("pm_enclave_sign")
public func sign(_ asks: Bool, _ wrapped: UnsafePointer<UInt8>, _ length: Int, _ message: UnsafePointer<UInt8>, _ messageLength: Int, _ reason: UnsafePointer<CChar>, _ signature: UnsafeMutablePointer<UInt8>) -> Int32 {
    guard SecureEnclave.isAvailable, let access = access(asks) else { return unavailable }
    let context = LAContext()
    if asks {
        let answered = DispatchSemaphore(value: 0)
        var yes = false
        context.evaluateAccessControl(access, operation: .useKeySign, localizedReason: String(cString: reason)) { passed, _ in
            yes = passed
            answered.signal()
        }
        answered.wait()
        guard yes else { return refused }
    } else {
        context.interactionNotAllowed = true
    }
    guard let key = try? SecureEnclave.P256.Signing.PrivateKey(dataRepresentation: Data(bytes: wrapped, count: length), authenticationContext: context) else { return gone }
    guard let made = try? key.signature(for: Data(bytes: message, count: messageLength)), made.rawRepresentation.count == 64 else { return refused }
    made.rawRepresentation.copyBytes(to: signature, count: 64)
    return done
}
