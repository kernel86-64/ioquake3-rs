import Foundation
import UIKit

@_silgen_name("ioq3_ios_main")
private func ioq3_ios_main(_ argc: Int32, _ argv: UnsafePointer<UnsafePointer<CChar>?>?) -> Int32

@MainActor
final class QuakeEngineBridge: ObservableObject {
    @Published private(set) var isRunning: Bool = false
    @Published private(set) var lastExitCode: Int32?

    func launch(arguments: [String]) {
        guard !isRunning else { return }
        isRunning = true
        lastExitCode = nil
        OrientationController.lockLandscape()

        // Defer one run-loop tick so SwiftUI settles before SDL2 presents its UIWindow.
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            let exitCode = Self.invokeRustMain(arguments: arguments)
            OrientationController.unlockAll()
            self.lastExitCode = exitCode
            self.isRunning = false
        }
    }

    private static func invokeRustMain(arguments: [String]) -> Int32 {
        let fullArgs = ["ioquake3-rs"] + arguments
        var cStrings: [UnsafeMutablePointer<CChar>?] = fullArgs.map { strdup($0) }
        defer {
            for ptr in cStrings {
                free(ptr)
            }
        }
        cStrings.append(nil)

        let constPtrs: [UnsafePointer<CChar>?] = cStrings.map { ptr in
            ptr.map { UnsafePointer($0) }
        }
        let argc = Int32(fullArgs.count)
        return constPtrs.withUnsafeBufferPointer { buffer in
            ioq3_ios_main(argc, buffer.baseAddress)
        }
    }
}

@MainActor
enum OrientationController {
    static var supportedMask: UIInterfaceOrientationMask = .allButUpsideDown

    static func lockLandscape() {
        supportedMask = .landscape
        requestGeometryUpdate(.landscape)
    }

    static func unlockAll() {
        supportedMask = .allButUpsideDown
        requestGeometryUpdate(.allButUpsideDown)
    }

    private static func requestGeometryUpdate(_ mask: UIInterfaceOrientationMask) {
        guard let scene = UIApplication.shared.connectedScenes.first as? UIWindowScene else {
            return
        }
        let prefs = UIWindowScene.GeometryPreferences.iOS(interfaceOrientations: mask)
        scene.requestGeometryUpdate(prefs) { _ in }
    }
}
