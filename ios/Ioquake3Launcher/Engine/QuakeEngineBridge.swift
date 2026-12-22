import Foundation
import UIKit

@_silgen_name("ioq3_ios_main")
private func ioq3_ios_main(_ argc: Int32, _ argv: UnsafePointer<UnsafePointer<CChar>?>?) -> Int32

@MainActor
final class QuakeEngineBridge: ObservableObject {
    @Published private(set) var isRunning: Bool = false
    @Published private(set) var lastExitCode: Int32?

    func launch(arguments: [String], useRetina: Bool, stretch43: Bool) {
        guard !isRunning else { return }
        isRunning = true
        lastExitCode = nil
        OrientationController.lockLandscape()

        if useRetina {
            unsetenv("IOQ3_NO_HIGHDPI")
        } else {
            setenv("IOQ3_NO_HIGHDPI", "1", 1)
        }
        if stretch43 {
            setenv("IOQ3_ASPECT_STRETCH", "4:3", 1)
        } else {
            unsetenv("IOQ3_ASPECT_STRETCH")
        }
        let isTablet = UIDevice.current.userInterfaceIdiom == .pad
        setenv("IOQ3_IS_TABLET", isTablet ? "1" : "0", 1)

        // Run via a RunLoop timer instead of DispatchQueue.main.async / Task so the serial
        // GCD main queue is NOT blocked while SDL_PollEvent pumps CFRunLoop (keeps keyboard responsive).
        Timer.scheduledTimer(withTimeInterval: 0.05, repeats: false) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self else { return }
                let exitCode = Self.invokeRustMain(arguments: arguments)
                OrientationController.unlockAll()
                self.lastExitCode = exitCode
                self.isRunning = false
            }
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
        if #available(iOS 16.0, *) {
            guard let scene = UIApplication.shared.connectedScenes.first as? UIWindowScene else {
                return
            }
            let prefs = UIWindowScene.GeometryPreferences.iOS(interfaceOrientations: mask)
            scene.requestGeometryUpdate(prefs) { _ in }
        } else {
            UIViewController.attemptRotationToDeviceOrientation()
        }
    }
}
