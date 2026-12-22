import SwiftUI
import UniformTypeIdentifiers

struct AssetsView: View {
    @ObservedObject var pakRepo: PakRepository

    @State private var showFileImporter = false
    @State private var showFolderImporter = false

    private static let pk3Type = UTType(filenameExtension: "pk3") ?? .data

    var body: some View {
        NavigationView {
            List {
                Section(
                    header: Text("Import Game Data"),
                    footer: Text("You can also copy pak0.pk3–pak8.pk3 directly via the Apple Files app under On My iPhone ▸ ioquake3-rs ▸ baseq3.")
                ) {
                    Button {
                        showFileImporter = true
                    } label: {
                        Label("Import .pk3 Archives", systemImage: "doc.badge.plus")
                    }

                    Button {
                        showFolderImporter = true
                    } label: {
                        Label("Import baseq3 Folder", systemImage: "folder.badge.plus")
                    }
                }

                if let status = pakRepo.lastStatusMessage {
                    Section {
                        Label(status, systemImage: "checkmark.circle.fill")
                            .foregroundColor(.green)
                    }
                }

                if let error = pakRepo.lastErrorMessage {
                    Section {
                        Label(error, systemImage: "exclamationmark.octagon.fill")
                            .foregroundColor(.red)
                    }
                }

                Section(header: HStack {
                    Text("Installed baseq3 (\(pakRepo.archives.count))")
                    Spacer()
                    if !pakRepo.archives.isEmpty {
                        Text(pakRepo.formattedTotalSize)
                            .foregroundColor(.secondary)
                    }
                }) {
                    if pakRepo.archives.isEmpty {
                        VStack(alignment: .leading, spacing: 6) {
                            Text("No .pk3 archives installed")
                                .font(.headline)
                            Text("Add pak0.pk3 (and optional pak1.pk3–pak8.pk3 patches or custom maps) to get started.")
                                .font(.subheadline)
                                .foregroundColor(.secondary)
                        }
                        .padding(.vertical, 6)
                    } else {
                        ForEach(pakRepo.archives) { archive in
                            HStack {
                                Image(systemName: archive.name.lowercased() == "pak0.pk3" ? "shippingbox.fill" : "archivebox")
                                    .foregroundColor(archive.name.lowercased() == "pak0.pk3" ? Color.accentColor : Color.secondary)
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(archive.name)
                                        .font(.body)
                                    Text(archive.formattedSize)
                                        .font(.caption)
                                        .foregroundColor(.secondary)
                                }
                            }
                        }
                        .onDelete { offsets in
                            for index in offsets {
                                pakRepo.delete(pakRepo.archives[index])
                            }
                        }
                    }
                }
            }
            .listStyle(InsetGroupedListStyle())
            .navigationTitle("Game Data")
            .toolbar {
                ToolbarItem(placement: .navigationBarTrailing) {
                    Button {
                        pakRepo.refresh()
                    } label: {
                        Image(systemName: "arrow.clockwise")
                    }
                    .accessibilityLabel("Refresh archives")
                }
            }
            .fileImporter(
                isPresented: $showFileImporter,
                allowedContentTypes: [Self.pk3Type, .zip, .data],
                allowsMultipleSelection: true
            ) { result in
                if case .success(let urls) = result {
                    pakRepo.importUrls(urls)
                }
            }
            .fileImporter(
                isPresented: $showFolderImporter,
                allowedContentTypes: [.folder],
                allowsMultipleSelection: false
            ) { result in
                if case .success(let urls) = result {
                    pakRepo.importUrls(urls)
                }
            }
        }
        .navigationViewStyle(StackNavigationViewStyle())
    }
}
