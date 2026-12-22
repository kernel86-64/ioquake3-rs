import Foundation
import SwiftUI
import UIKit

struct ResolutionPreset: Identifiable, Hashable {
    let id: Int
    let label: String
    let useRetina: Bool
    let stretch43: Bool
}

@MainActor
final class LauncherConfig: ObservableObject {
    @AppStorage("ioq3.launchArgs") var launchArgs: String = ""
    @AppStorage("ioq3.resIndex") var resIndex: Int = 0
    @AppStorage("ioq3.maxFps") var maxFps: Int = 60
    @AppStorage("ioq3.fov") var fov: Double = 95.0
    @AppStorage("ioq3.gamma") var gamma: Double = 1.15
    @AppStorage("ioq3.picmip") var picmip: Int = 0
    @AppStorage("ioq3.simpleItems") var simpleItems: Bool = false
    @AppStorage("ioq3.vertexLight") var vertexLight: Bool = false
    @AppStorage("ioq3.dynamicLight") var dynamicLight: Bool = true
    @AppStorage("ioq3.fastSky") var fastSky: Bool = false
    @AppStorage("ioq3.marks") var marks: Bool = true
    @AppStorage("ioq3.drawFps") var drawFps: Bool = true
    @AppStorage("ioq3.perfOverlay") var perfOverlay: Bool = false

    static func resolutionOptions() -> [ResolutionPreset] {
        let scr = UIScreen.main
        let ptW = Int(round(max(scr.bounds.width, scr.bounds.height)))
        let ptH = Int(round(min(scr.bounds.width, scr.bounds.height)))
        let natW = Int(round(CGFloat(ptW) * scr.scale))
        let natH = Int(round(CGFloat(ptH) * scr.scale))

        if UIDevice.current.userInterfaceIdiom == .pad {
            return [
                ResolutionPreset(id: 0, label: "\(natW)x\(natH) (Retina \(Int(scr.scale))x)", useRetina: true, stretch43: false),
                ResolutionPreset(id: 1, label: "\(ptW)x\(ptH) (Native 1x)", useRetina: false, stretch43: false),
            ]
        } else {
            return [
                ResolutionPreset(id: 0, label: "\(natW)x\(natH) (Native Retina)", useRetina: true, stretch43: false),
                ResolutionPreset(id: 1, label: "\(ptW)x\(ptH) (Native 1x)", useRetina: false, stretch43: false),
                ResolutionPreset(id: 2, label: "4:3 Stretch (Retina)", useRetina: true, stretch43: true),
                ResolutionPreset(id: 3, label: "4:3 Stretch (1x Fast)", useRetina: false, stretch43: true),
            ]
        }
    }

    var selectedResolution: ResolutionPreset {
        let opts = Self.resolutionOptions()
        if resIndex >= 0 && resIndex < opts.count {
            return opts[resIndex]
        }
        return opts[0]
    }

    func resetDefaults() {
        launchArgs = ""
        resIndex = 0
        maxFps = 60
        fov = 95.0
        gamma = 1.15
        picmip = 0
        simpleItems = false
        vertexLight = false
        dynamicLight = true
        fastSky = false
        marks = true
        drawFps = true
        perfOverlay = false
    }

    func buildCliArguments(basedir: String) -> [String] {
        let clampedFps = min(max(maxFps, 0), 1000)
        let clampedPicmip = min(max(picmip, 0), 10)
        var args: [String] = [
            "--basedir", basedir,
            "+set", "cg_fov", String(format: "%.0f", fov),
            "+set", "com_maxfps", "\(clampedFps)",
            "+set", "r_gamma", String(format: "%.2f", gamma),
            "+set", "r_picmip", "\(clampedPicmip)",
            "+set", "cg_simpleItems", simpleItems ? "1" : "0",
            "+set", "r_vertexLight", vertexLight ? "1" : "0",
            "+set", "r_dynamiclight", dynamicLight ? "1" : "0",
            "+set", "r_fastsky", fastSky ? "1" : "0",
            "+set", "cg_marks", marks ? "1" : "0",
            "+set", "cg_drawFPS", drawFps ? "1" : "0",
            "+set", "r_perfOverlay", perfOverlay ? "1" : "0",
        ]
        args.append(contentsOf: Self.tokenizeArgs(launchArgs))
        return args
    }

    static func tokenizeArgs(_ raw: String) -> [String] {
        var tokens: [String] = []
        var current = ""
        var inQuotes = false
        for ch in raw {
            if ch == "\"" {
                inQuotes.toggle()
            } else if !inQuotes && ch.isWhitespace {
                if !current.isEmpty {
                    tokens.append(current)
                    current = ""
                }
            } else {
                current.append(ch)
            }
        }
        if !current.isEmpty {
            tokens.append(current)
        }
        return tokens
    }
}
