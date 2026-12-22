import SwiftUI
import UIKit

final class Ioquake3AppDelegate: NSObject, UIApplicationDelegate {
    func application(
        _ application: UIApplication,
        supportedInterfaceOrientationsFor window: UIWindow?
    ) -> UIInterfaceOrientationMask {
        OrientationController.supportedMask
    }
}

@main
struct Ioquake3LauncherApp: App {
    @UIApplicationDelegateAdaptor(Ioquake3AppDelegate.self) private var appDelegate

    @StateObject private var config = LauncherConfig()
    @StateObject private var pakRepo = PakRepository()
    @StateObject private var engine = QuakeEngineBridge()
    @State private var selectedTab = 0

    var body: some Scene {
        WindowGroup {
            TabView(selection: $selectedTab) {
                PlayView(
                    config: config,
                    pakRepo: pakRepo,
                    engine: engine,
                    onOpenAssets: { selectedTab = 1 }
                )
                .tabItem {
                    Label("Play", systemImage: "play.circle.fill")
                }
                .tag(0)

                AssetsView(pakRepo: pakRepo)
                    .tabItem {
                        Label("Assets", systemImage: "shippingbox.fill")
                    }
                    .tag(1)

                SettingsView(config: config)
                    .tabItem {
                        Label("Settings", systemImage: "slider.horizontal.3")
                    }
                    .tag(2)
            }
        }
    }
}
