import SwiftUI

struct PlayView: View {
    @ObservedObject var config: LauncherConfig
    @ObservedObject var pakRepo: PakRepository
    @ObservedObject var engine: QuakeEngineBridge
    let onOpenAssets: () -> Void

    @State private var showCliPreview = false

    private var cliArguments: [String] {
        config.buildCliArguments(basedir: pakRepo.documentsDirectory.path)
    }

    var body: some View {
        NavigationStack {
            List {
                Section {
                    HStack(spacing: 14) {
                        Image(systemName: pakRepo.hasPak0 ? "checkmark.seal.fill" : "exclamationmark.triangle.fill")
                            .font(.title)
                            .foregroundStyle(pakRepo.hasPak0 ? Color.green : Color.orange)

                        VStack(alignment: .leading, spacing: 3) {
                            Text(pakRepo.hasPak0 ? "Quake III Arena Ready" : "Game Data Required")
                                .font(.headline)
                            Text(
                                pakRepo.hasPak0
                                    ? "\(pakRepo.archives.count) archive\(pakRepo.archives.count == 1 ? "" : "s") (\(pakRepo.formattedTotalSize)) in baseq3/"
                                    : "Import pak0.pk3 from your Quake III Arena copy to play."
                            )
                            .font(.subheadline)
                            .foregroundStyle(.secondary)
                        }

                        Spacer()
                    }
                    .padding(.vertical, 4)

                    if !pakRepo.hasPak0 {
                        Button {
                            onOpenAssets()
                        } label: {
                            Label("Import baseq3 Data", systemImage: "folder.badge.plus")
                        }
                    }
                } header: {
                    Text("Status")
                }

                Section {
                    Picker("Preset", selection: $config.preset) {
                        ForEach(LaunchPreset.allCases) { preset in
                            Text(preset.rawValue).tag(preset)
                        }
                    }
                    .pickerStyle(.segmented)
                    .listRowBackground(Color.clear)
                    .listRowInsets(EdgeInsets(top: 4, leading: 0, bottom: 4, trailing: 0))
                } header: {
                    Text("Performance Preset")
                }

                Section {
                    Picker("Start Mode", selection: $config.target) {
                        ForEach(LaunchTarget.allCases) { mode in
                            Text(mode.rawValue).tag(mode)
                        }
                    }
                    .pickerStyle(.segmented)

                    switch config.target {
                    case .mainMenu:
                        Label("Opens the classic Quake III Arena main menu.", systemImage: "gamecontroller")
                            .font(.subheadline)
                            .foregroundStyle(.secondary)
                    case .skirmish:
                        Picker("Arena", selection: $config.skirmishMap) {
                            ForEach(LauncherConfig.popularMaps, id: \.id) { map in
                                Text(map.title).tag(map.id)
                            }
                        }
                        Stepper("Bots: \(config.skirmishBots)", value: $config.skirmishBots, in: 0...12)
                    case .connect:
                        TextField("Server address (host:27960)", text: $config.serverAddress)
                            .keyboardType(.URL)
                            .textInputAutocapitalization(.never)
                            .autocorrectionDisabled()
                    }
                } header: {
                    Text("Launch Target")
                }

                Section {
                    Button {
                        engine.launch(arguments: cliArguments)
                    } label: {
                        HStack {
                            Spacer()
                            if engine.isRunning {
                                ProgressView()
                                    .tint(.white)
                                Text("Running...")
                                    .fontWeight(.semibold)
                            } else {
                                Image(systemName: "play.fill")
                                Text("Launch Quake III")
                                    .fontWeight(.semibold)
                            }
                            Spacer()
                        }
                        .padding(.vertical, 8)
                    }
                    .buttonStyle(.borderedProminent)
                    .buttonBorderShape(.capsule)
                    .disabled(!pakRepo.hasPak0 || engine.isRunning)
                    .listRowBackground(Color.clear)
                    .listRowInsets(EdgeInsets(top: 6, leading: 0, bottom: 6, trailing: 0))
                } footer: {
                    if let code = engine.lastExitCode, code != 0 {
                        Text("Last session exited with code \(code).")
                            .foregroundStyle(.orange)
                    } else {
                        Text("Pure Rust engine · OpenGL ES 1.1 · Touch, MFi & Bluetooth controller support.")
                    }
                }

                Section {
                    DisclosureGroup("Launch Command Preview", isExpanded: $showCliPreview) {
                        Text((["ioquake3-rs"] + cliArguments).joined(separator: " "))
                            .font(.system(.caption, design: .monospaced))
                            .foregroundStyle(.secondary)
                            .textSelection(.enabled)
                            .padding(.vertical, 4)
                    }
                }
            }
            .listStyle(.insetGrouped)
            .navigationTitle("ioquake3-rs")
            .refreshable {
                pakRepo.refresh()
            }
        }
    }
}
