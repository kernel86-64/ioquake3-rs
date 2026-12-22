import Foundation
import SwiftUI

enum LaunchPreset: String, CaseIterable, Identifiable {
    case balanced = "Balanced"
    case arena120 = "120 Hz"
    case battery = "Battery"
    case classic = "Classic"

    var id: String { rawValue }
}

enum LaunchTarget: String, CaseIterable, Identifiable {
    case mainMenu = "Main Menu"
    case skirmish = "Skirmish"
    case connect = "Server"

    var id: String { rawValue }
}

@MainActor
final class LauncherConfig: ObservableObject {
    @AppStorage("ioq3.preset") var presetRaw: String = LaunchPreset.balanced.rawValue
    @AppStorage("ioq3.target") var targetRaw: String = LaunchTarget.mainMenu.rawValue
    @AppStorage("ioq3.skirmishMap") var skirmishMap: String = "q3dm6"
    @AppStorage("ioq3.skirmishBots") var skirmishBots: Int = 4
    @AppStorage("ioq3.serverAddress") var serverAddress: String = ""

    @AppStorage("ioq3.fov") var fov: Double = 100.0
    @AppStorage("ioq3.maxFps") var maxFps: Int = 120
    @AppStorage("ioq3.msaa") var msaa: Int = 0
    @AppStorage("ioq3.gamma") var gamma: Double = 1.15
    @AppStorage("ioq3.drawFps") var drawFps: Bool = true

    @AppStorage("ioq3.sensitivity") var sensitivity: Double = 5.0
    @AppStorage("ioq3.masterVolume") var masterVolume: Double = 0.8
    @AppStorage("ioq3.musicVolume") var musicVolume: Double = 0.5
    @AppStorage("ioq3.extraArgs") var extraArgs: String = ""

    static let popularMaps: [(id: String, title: String)] = [
        ("q3dm6", "Q3DM6 — The Camping Grounds"),
        ("q3dm17", "Q3DM17 — The Longest Yard"),
        ("q3tourney2", "Q3TOURNEY2 — The Proving Grounds"),
        ("q3dm1", "Q3DM1 — Arena Gate"),
        ("q3dm7", "Q3DM7 — Temple of Retribution"),
    ]

    var preset: LaunchPreset {
        get { LaunchPreset(rawValue: presetRaw) ?? .balanced }
        set {
            presetRaw = newValue.rawValue
            applyPreset(newValue)
        }
    }

    var target: LaunchTarget {
        get { LaunchTarget(rawValue: targetRaw) ?? .mainMenu }
        set { targetRaw = newValue.rawValue }
    }

    func applyPreset(_ preset: LaunchPreset) {
        switch preset {
        case .balanced:
            fov = 100.0
            maxFps = 120
            msaa = 0
            gamma = 1.15
            drawFps = true
        case .arena120:
            fov = 110.0
            maxFps = 120
            msaa = 0
            gamma = 1.25
            drawFps = true
        case .battery:
            fov = 95.0
            maxFps = 60
            msaa = 0
            gamma = 1.05
            drawFps = false
        case .classic:
            fov = 90.0
            maxFps = 125
            msaa = 2
            gamma = 1.0
            drawFps = false
        }
    }

    func resetDefaults() {
        preset = .balanced
        target = .mainMenu
        skirmishMap = "q3dm6"
        skirmishBots = 4
        serverAddress = ""
        sensitivity = 5.0
        masterVolume = 0.8
        musicVolume = 0.5
        extraArgs = ""
    }

    func buildCliArguments(basedir: String) -> [String] {
        var args: [String] = [
            "--basedir", basedir,
            "+set", "cg_fov", String(format: "%.0f", fov),
            "+set", "com_maxfps", "\(maxFps)",
            "+set", "r_ext_multisample", "\(msaa)",
            "+set", "r_gamma", String(format: "%.2f", gamma),
            "+set", "cg_drawFPS", drawFps ? "1" : "0",
            "+set", "sensitivity", String(format: "%.1f", sensitivity),
            "+set", "s_volume", String(format: "%.2f", masterVolume),
            "+set", "s_musicvolume", String(format: "%.2f", musicVolume),
        ]

        switch target {
        case .mainMenu:
            break
        case .skirmish:
            args.append(contentsOf: [
                "--map", skirmishMap,
                "--bots", "\(skirmishBots)",
            ])
        case .connect:
            let trimmed = serverAddress.trimmingCharacters(in: .whitespacesAndNewlines)
            if !trimmed.isEmpty {
                args.append(contentsOf: ["--connect", trimmed])
            }
        }

        let extras = extraArgs
            .split(whereSeparator: { $0.isWhitespace })
            .map(String.init)
        args.append(contentsOf: extras)
        return args
    }
}
