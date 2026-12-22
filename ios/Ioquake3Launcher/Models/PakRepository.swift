import Foundation

struct PakArchiveInfo: Identifiable, Hashable {
    let url: URL
    let name: String
    let sizeBytes: Int64

    var id: String { url.path }

    var formattedSize: String {
        ByteCountFormatter.string(fromByteCount: sizeBytes, countStyle: .file)
    }
}

@MainActor
final class PakRepository: ObservableObject {
    @Published private(set) var archives: [PakArchiveInfo] = []
    @Published private(set) var lastStatusMessage: String?
    @Published private(set) var lastErrorMessage: String?

    let documentsDirectory: URL
    let baseq3Directory: URL

    init() {
        let fm = FileManager.default
        let docs = fm.urls(for: .documentDirectory, in: .userDomainMask).first
            ?? URL(fileURLWithPath: NSHomeDirectory()).appendingPathComponent("Documents", isDirectory: true)
        self.documentsDirectory = docs
        self.baseq3Directory = docs.appendingPathComponent("baseq3", isDirectory: true)
        try? fm.createDirectory(at: baseq3Directory, withIntermediateDirectories: true)
        refresh()
    }

    var hasPak0: Bool {
        archives.contains { $0.name.lowercased() == "pak0.pk3" }
    }

    var totalBytes: Int64 {
        archives.reduce(0) { $0 + $1.sizeBytes }
    }

    var formattedTotalSize: String {
        ByteCountFormatter.string(fromByteCount: totalBytes, countStyle: .file)
    }

    func refresh() {
        let fm = FileManager.default
        try? fm.createDirectory(at: baseq3Directory, withIntermediateDirectories: true)
        guard let urls = try? fm.contentsOfDirectory(
            at: baseq3Directory,
            includingPropertiesForKeys: [.fileSizeKey, .isRegularFileKey],
            options: [.skipsHiddenFiles]
        ) else {
            archives = []
            return
        }

        archives = urls
            .filter { $0.pathExtension.lowercased() == "pk3" }
            .compactMap { url -> PakArchiveInfo? in
                let values = try? url.resourceValues(forKeys: [.fileSizeKey, .isRegularFileKey])
                guard values?.isRegularFile == true else { return nil }
                return PakArchiveInfo(
                    url: url,
                    name: url.lastPathComponent,
                    sizeBytes: Int64(values?.fileSize ?? 0)
                )
            }
            .sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
    }

    func importUrls(_ urls: [URL]) {
        lastErrorMessage = nil
        lastStatusMessage = nil
        let fm = FileManager.default
        try? fm.createDirectory(at: baseq3Directory, withIntermediateDirectories: true)

        var importedCount = 0
        var firstError: String?

        for url in urls {
            let scoped = url.startAccessingSecurityScopedResource()
            defer {
                if scoped {
                    url.stopAccessingSecurityScopedResource()
                }
            }

            var isDir: ObjCBool = false
            guard fm.fileExists(atPath: url.path, isDirectory: &isDir) else { continue }

            if isDir.boolValue {
                if let children = try? fm.contentsOfDirectory(
                    at: url,
                    includingPropertiesForKeys: [.isRegularFileKey],
                    options: [.skipsHiddenFiles]
                ) {
                    for child in children where child.pathExtension.lowercased() == "pk3" {
                        do {
                            try copyPakFile(from: child)
                            importedCount += 1
                        } catch {
                            firstError = firstError ?? error.localizedDescription
                        }
                    }
                }
            } else if url.pathExtension.lowercased() == "pk3" {
                do {
                    try copyPakFile(from: url)
                    importedCount += 1
                } catch {
                    firstError = firstError ?? error.localizedDescription
                }
            }
        }

        refresh()
        if importedCount > 0 {
            lastStatusMessage = "Imported \(importedCount) archive\(importedCount == 1 ? "" : "s") into baseq3/."
        } else if let firstError {
            lastErrorMessage = firstError
        } else {
            lastErrorMessage = "No .pk3 archives found in the selected items."
        }
    }

    func delete(_ archive: PakArchiveInfo) {
        lastErrorMessage = nil
        do {
            try FileManager.default.removeItem(at: archive.url)
            refresh()
        } catch {
            lastErrorMessage = error.localizedDescription
        }
    }

    private func copyPakFile(from source: URL) throws {
        let fm = FileManager.default
        let dest = baseq3Directory.appendingPathComponent(source.lastPathComponent)
        if fm.fileExists(atPath: dest.path) {
            try fm.removeItem(at: dest)
        }
        try fm.copyItem(at: source, to: dest)
    }
}
