import SwiftUI

struct SettingsView: View {
    @ObservedObject var config: LauncherConfig
    @State private var maxFpsText: String = ""

    var body: some View {
        NavigationView {
            Form {
                Section(
                    header: Text("Display"),
                    footer: Text("Max FPS: enter 0 for unlimited, or 30 / 60 / 120 / 125.")
                ) {
                    Picker("Resolution", selection: $config.resIndex) {
                        ForEach(LauncherConfig.resolutionOptions()) { opt in
                            Text(opt.label).tag(opt.id)
                        }
                    }

                    HStack {
                        Text("Max FPS (com_maxfps)")
                        Spacer()
                        TextField("60", text: $maxFpsText)
                            .keyboardType(.numberPad)
                            .multilineTextAlignment(.trailing)
                            .frame(width: 90)
                            .onChange(of: maxFpsText) { newValue in
                                let filtered = newValue.filter { $0.isNumber }
                                if filtered != newValue {
                                    maxFpsText = filtered
                                }
                                config.maxFps = min(max(Int(filtered) ?? 0, 0), 1000)
                            }
                    }

                    VStack(alignment: .leading) {
                        HStack {
                            Text("FOV (cg_fov)")
                            Spacer()
                            Text("\(Int(config.fov))°")
                                .foregroundColor(.secondary)
                        }
                        Slider(value: $config.fov, in: 65...125, step: 1)
                    }

                    VStack(alignment: .leading) {
                        HStack {
                            Text("Gamma (r_gamma)")
                            Spacer()
                            Text(String(format: "%.2f", config.gamma))
                                .foregroundColor(.secondary)
                        }
                        Slider(value: $config.gamma, in: 0.8...2.0, step: 0.05)
                    }
                }

                Section(header: Text("Renderer Quality")) {
                    Stepper(value: $config.picmip, in: 0...10) {
                        HStack {
                            Text("Textures (r_picmip)")
                            Spacer()
                            Text("\(config.picmip)")
                                .foregroundColor(.secondary)
                        }
                    }
                    Toggle("Simple Items (2D Sprites)", isOn: $config.simpleItems)
                    Toggle("Vertex Lighting (Faster)", isOn: $config.vertexLight)
                    Toggle("Dynamic Lights", isOn: $config.dynamicLight)
                    Toggle("Fast Sky (Skip Skybox)", isOn: $config.fastSky)
                    Toggle("Wall Impact Marks", isOn: $config.marks)
                }

                Section(
                    header: Text("Diagnostics"),
                    footer: Text("Performance Overlay (r_perfOverlay 1) shows live FPS, SIM (UI/SV/GM/AUD), REND, SWAP ms, draw calls, and triangles.")
                ) {
                    Toggle("Show FPS Counter", isOn: $config.drawFps)
                    Toggle("Performance Overlay", isOn: $config.perfOverlay)
                }

                Section {
                    Button(action: {
                        config.resetDefaults()
                        maxFpsText = "\(config.maxFps)"
                    }) {
                        HStack {
                            Spacer()
                            Text("Reset Settings to Defaults")
                                .foregroundColor(.red)
                            Spacer()
                        }
                    }
                }
            }
            .navigationTitle("Settings")
            .onAppear {
                maxFpsText = "\(config.maxFps)"
            }
        }
        .navigationViewStyle(StackNavigationViewStyle())
    }
}
