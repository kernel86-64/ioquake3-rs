import SwiftUI

struct SettingsView: View {
    @ObservedObject var config: LauncherConfig

    var body: some View {
        NavigationStack {
            Form {
                Section("Display & Graphics") {
                    VStack(alignment: .leading, spacing: 6) {
                        HStack {
                            Text("Field of View")
                            Spacer()
                            Text("\(Int(config.fov))°")
                                .foregroundStyle(.secondary)
                                .monospacedDigit()
                        }
                        Slider(value: $config.fov, in: 65...130, step: 1)
                    }

                    Picker("Frame Rate Cap", selection: $config.maxFps) {
                        Text("30 FPS").tag(30)
                        Text("60 FPS").tag(60)
                        Text("120 FPS (ProMotion)").tag(120)
                        Text("125 FPS (Classic Q3)").tag(125)
                    }

                    Picker("MSAA Anti-Aliasing", selection: $config.msaa) {
                        Text("Off").tag(0)
                        Text("2× MSAA").tag(2)
                        Text("4× MSAA").tag(4)
                    }

                    VStack(alignment: .leading, spacing: 6) {
                        HStack {
                            Text("Gamma")
                            Spacer()
                            Text(String(format: "%.2f", config.gamma))
                                .foregroundStyle(.secondary)
                                .monospacedDigit()
                        }
                        Slider(value: $config.gamma, in: 0.8...2.0, step: 0.05)
                    }

                    Toggle("Show FPS Counter", isOn: $config.drawFps)
                }

                Section("Controls & Audio") {
                    VStack(alignment: .leading, spacing: 6) {
                        HStack {
                            Text("Look Sensitivity")
                            Spacer()
                            Text(String(format: "%.1f", config.sensitivity))
                                .foregroundStyle(.secondary)
                                .monospacedDigit()
                        }
                        Slider(value: $config.sensitivity, in: 1.0...15.0, step: 0.5)
                    }

                    VStack(alignment: .leading, spacing: 6) {
                        HStack {
                            Text("Effects Volume")
                            Spacer()
                            Text("\(Int(config.masterVolume * 100))%")
                                .foregroundStyle(.secondary)
                                .monospacedDigit()
                        }
                        Slider(value: $config.masterVolume, in: 0.0...1.0, step: 0.05)
                    }

                    VStack(alignment: .leading, spacing: 6) {
                        HStack {
                            Text("Music Volume")
                            Spacer()
                            Text("\(Int(config.musicVolume * 100))%")
                                .foregroundStyle(.secondary)
                                .monospacedDigit()
                        }
                        Slider(value: $config.musicVolume, in: 0.0...1.0, step: 0.05)
                    }
                }

                Section {
                    TextField("e.g. +set cg_drawGun 1 +set r_vertexLight 0", text: $config.extraArgs)
                        .font(.system(.body, design: .monospaced))
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                } header: {
                    Text("Extra CLI Arguments")
                }

                Section {
                    Button("Reset Settings to Defaults", role: .destructive) {
                        config.resetDefaults()
                    }
                }
            }
            .navigationTitle("Settings")
        }
    }
}
