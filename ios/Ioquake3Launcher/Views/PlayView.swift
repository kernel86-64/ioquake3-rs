import SwiftUI
import UIKit

struct PlayView: View {
    @ObservedObject var config: LauncherConfig
    @ObservedObject var pakRepo: PakRepository
    @ObservedObject var engine: QuakeEngineBridge
    let onOpenAssets: () -> Void

    var body: some View {
        NavigationView {
            Form {
                Section(header: Text("Engine Status")) {
                    HStack {
                        Text("Game Assets (baseq3)")
                        Spacer()
                        if pakRepo.hasPak0 {
                            Text("Ready • \(pakRepo.archives.count) pk3 (\(pakRepo.formattedTotalSize))")
                                .foregroundColor(.green)
                        } else {
                            Button("Missing pak0.pk3") {
                                onOpenAssets()
                            }
                            .foregroundColor(.red)
                        }
                    }

                    HStack {
                        Text("Resolution")
                        Spacer()
                        Text(config.selectedResolution.label)
                            .foregroundColor(.secondary)
                    }

                    HStack {
                        Text("Runtime")
                        Spacer()
                        Text("\(UIDevice.current.model) • iOS \(UIDevice.current.systemVersion) • GLES 1.1")
                            .foregroundColor(.secondary)
                    }
                }

                Section(
                    header: Text("Launch Arguments"),
                    footer: Text("Standard ioquake3 CLI flags, e.g. +map q3dm6 +addbot sarge 3 +connect 192.168.1.10:27960")
                ) {
                    TextField("+map q3dm6 +set r_perfOverlay 1", text: $config.launchArgs)
                        .font(.system(.body, design: .monospaced))
                        .disableAutocorrection(true)
                        .autocapitalization(.none)
                }

                Section(
                    footer: Text("4-Finger Claw HUD: Top-Left FIRE • Top-Right JUMP/WEAP • Bottom-Left Stick • Right Aim.")
                ) {
                    Button {
                        let args = config.buildCliArguments(basedir: pakRepo.documentsDirectory.path)
                        let res = config.selectedResolution
                        engine.launch(
                            arguments: args,
                            useRetina: res.useRetina,
                            stretch43: res.stretch43
                        )
                    } label: {
                        HStack {
                            Spacer()
                            if engine.isRunning {
                                ProgressView()
                                    .padding(.trailing, 6)
                                Text("Launching Engine...")
                                    .fontWeight(.semibold)
                            } else {
                                Image(systemName: "play.fill")
                                Text("Launch Quake III Arena")
                                    .fontWeight(.semibold)
                            }
                            Spacer()
                        }
                        .padding(.vertical, 6)
                    }
                    .disabled(!pakRepo.hasPak0 || engine.isRunning)
                }
            }
            .navigationTitle("ioquake3-rs")
        }
        .navigationViewStyle(StackNavigationViewStyle())
    }
}
