import AppKit
import SwiftUI

// The sample owns the project state and handles every edit. AppKit owns
// presentation, menu tracking, keyboard focus and dismissal.
private struct Versions: Decodable, Equatable {
    struct Version: Decodable, Equatable, Identifiable {
        let id, name, author: String
        let remote: Bool?
    }
    struct Branch: Decodable, Equatable, Identifiable {
        let id, name, status: String
        let comment: String?
        let changes: Int?
    }
    struct Person: Decodable, Equatable {
        let name, role: String
    }
    struct Page: Codable, Equatable {
        var heading, note, deadline: String
        var vote, download, dark: Bool
    }
    let history: [Version]
    let branches: [Branch]
    let people: [Person]
    let access, tab, error: String
    let page: Page
    let pending: Bool
    let fork: Bool
}

@MainActor private final class VersionModel: ObservableObject {
    @Published var data: Versions
    var callback: ((NSString) -> Void)?
    let artwork: NSImage?
    init(_ data: Versions, artwork: String) {
        self.data = data
        self.artwork = NSImage(contentsOfFile: artwork)
    }
    func send(_ action: String, _ id: String = "", _ value: String = "") {
        if let encoded = try? JSONEncoder().encode([action, id, value]) {
            callback?(String(decoding: encoded, as: UTF8.self) as NSString)
        }
    }
}

private struct Highlight: ButtonStyle {
    @State private var hovered = false
    func makeBody(configuration: Configuration) -> some View {
        configuration.label.contentShape(Rectangle())
            .background(.primary.opacity(configuration.isPressed ? 0.16 : hovered ? 0.08 : 0),
                        in: RoundedRectangle(cornerRadius: 8))
            .onHover { hovered = $0 }
    }
}

private struct VersionsView: View {
    @ObservedObject var model: VersionModel
    @State private var form = ""
    @State private var name = ""
    @State private var selected = ""
    @State private var pageTitle = ""
    @State private var branchHover = false
    private let roles = ["Can view", "Can comment", "Can suggest", "Can edit", "Can merge"]
    private var data: Versions { model.data }
    private var branches: [Versions.Branch] { data.branches.filter { $0.status != "Merged" } }
    private let orange = Color(red: 1, green: 0.55, blue: 0.31)

    var body: some View {
        VStack(spacing: 10) {
            HStack {
                Picker("Section", selection: Binding(get: { data.tab }, set: {
                    form = ""; name = ""; model.send("tab", $0)
                })) {
                    Text("History").tag("History")
                    Text("Share").tag("Share")
                }.labelsHidden().pickerStyle(.segmented).fixedSize()
                Spacer()
                if data.tab == "History" { branchMenu }
            }.frame(height: 26)
            if form != "" {
                editor
            } else if data.tab == "Share" {
                share
            } else {
                history
            }
            if !data.error.isEmpty { Text(data.error).foregroundStyle(orange).font(.caption) }
        }
        .font(.system(size: 12)).padding(12).frame(width: 348)
        .fixedSize(horizontal: false, vertical: true)
        .disabled(data.pending)
        .onAppear { if data.fork { form = "Branch from here" } }
        .onChange(of: data.fork) { _, fork in if fork { form = "Branch from here" } }
    }

    private func suggestionRow(_ branch: Versions.Branch) -> some View {
        Button { model.send("branch", branch.id) } label: {
            HStack(spacing: 8) {
                Image(systemName: "point.3.connected.trianglepath.dotted")
                Text(branch.name).fontWeight(.medium).lineLimit(1)
                Spacer()
                if let changes = branch.changes {
                    Text(changes == 1 ? "1 layer" : "\(changes) layers").foregroundStyle(.secondary)
                }
                Image(systemName: "chevron.right").font(.caption).foregroundStyle(.secondary)
            }
            .padding(.horizontal, 10).frame(height: 34)
        }.buttonStyle(Highlight()).help("Compare with Main")
    }

    private var branchMenu: some View {
        Menu {
            Section("Branches") {
                Button { form = ""; model.send("tab", "History") } label: {
                    Label("Main", systemImage: "checkmark")
                }
                ForEach(branches) { branch in
                    Button(branch.name) { model.send("branch", branch.id) }
                }
            }
            Divider()
            Button("New Branch…") { form = "New branch"; name = "" }
                .keyboardShortcut("b", modifiers: [.option, .command])
            Button("Compare Branches…") { form = "Compare with Main" }.disabled(branches.isEmpty)
            Divider()
            Button("Save Version…") { form = "Save version"; name = "" }
        } label: {
            HStack(alignment: .center, spacing: 5) {
                Image(systemName: "point.3.connected.trianglepath.dotted").font(.system(size: 12))
                Text("Main").font(.system(size: 12, weight: .medium))
                Image(systemName: "chevron.up.chevron.down").font(.system(size: 9, weight: .medium)).foregroundStyle(.secondary)
            }
            .padding(.horizontal, 7).frame(height: 26).contentShape(Rectangle())
            .background(.primary.opacity(branchHover ? 0.1 : 0), in: RoundedRectangle(cornerRadius: 6))
        }.menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            .onHover { branchHover = $0 }.accessibilityLabel("Main, branches")
    }

    private var history: some View {
        let remote = data.history.filter { $0.remote == true }
        let local = data.history.filter { $0.remote != true }
        let suggestions = branches.filter { $0.status == "In review" }
        let extra = suggestions.isEmpty ? 0 : 40 + suggestions.count * 36
        let height = extra + data.history.count * 50 + (remote.isEmpty ? 0 : 31) + (local.isEmpty ? 0 : 37) + 4
        return ScrollView {
            VStack(alignment: .leading, spacing: 2) {
                if !suggestions.isEmpty {
                    Text("Suggested branches").foregroundStyle(.secondary)
                        .padding(.horizontal, 10).frame(height: 25)
                    ForEach(suggestions) { suggestionRow($0) }
                    Divider().padding(.vertical, 4)
                }
                if !remote.isEmpty {
                    Label("\(remote.count) new version\(remote.count == 1 ? "" : "s") · Not on this Mac", systemImage: "icloud.and.arrow.down")
                        .font(.system(size: 12, weight: .medium)).foregroundStyle(orange)
                        .padding(.horizontal, 10).frame(height: 27)
                    ForEach(remote) { versionRow($0) }
                }
                if !local.isEmpty {
                    if !remote.isEmpty { Divider().padding(.vertical, 4) }
                    Label("On this Mac", systemImage: "desktopcomputer")
                        .foregroundStyle(.secondary).padding(.horizontal, 10).frame(height: 23)
                    ForEach(local) { versionRow($0) }
                }
            }
        }.frame(height: CGFloat(min(432, height))).scrollBounceBehavior(.basedOnSize)
    }

    private func versionRow(_ version: Versions.Version) -> some View {
        Menu {
            Button("Compare") { model.send("compare", version.id) }
            Button("Branch from here…") { selected = version.id; name = ""; form = "Branch from here" }
            if version.remote == true {
                Button("Get latest") { model.send("sync") }
            }
            Divider()
            Button("Restore…") { selected = version.id; form = "Restore version" }
        } label: {
            VersionLabel(version: version, image: model.artwork)
        }.menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden)
    }

    @ViewBuilder private var editor: some View {
        VStack(alignment: .leading, spacing: 12) {
            Button { form = ""; selected = ""; name = ""; model.send("tab", data.tab) } label: {
                Label(form, systemImage: "chevron.left").fontWeight(.semibold)
            }.buttonStyle(.plain)
            if form == "Compare with Main" {
                ForEach(branches) { branch in
                    Button { model.send("compareBranch", branch.id) } label: {
                        HStack { Text(branch.name); Spacer(); Text(branch.status).foregroundStyle(.secondary) }.padding(8)
                    }.buttonStyle(Highlight())
                }
            } else if form == "Restore version" {
                Text("Restore this version as a new version on Main?")
                Button("Restore version") { model.send("restore", selected) }.buttonStyle(.borderedProminent)
            } else if form == "Review page" {
                TextField("Page title", text: $pageTitle)
                Button("Save review page") {
                    var page = data.page
                    page.heading = pageTitle.trimmingCharacters(in: .whitespacesAndNewlines)
                    if let encoded = try? JSONEncoder().encode(page) {
                        model.send("page", String(decoding: encoded, as: UTF8.self))
                        form = ""
                    }
                }.disabled(pageTitle.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            } else {
                let save = form == "Save version"
                TextField(save ? "Version name" : "Branch name", text: $name)
                Button(save ? "Save version" : "Create private branch") {
                    model.send(save ? "save" : "create", selected, name)
                    if save { form = "" }
                    name = ""; selected = ""
                }.keyboardShortcut(.defaultAction).disabled(name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        }.frame(maxWidth: .infinity, alignment: .leading).padding(6)
    }

    private var share: some View {
        VStack(spacing: 12) {
            HStack {
                TextField("Name or email", text: $name)
                Menu("Invite") {
                    ForEach(roles, id: \.self) { role in
                        Button(role) { model.send("invite", name, role); name = "" }
                    }
                }.fixedSize().disabled(name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
            VStack(spacing: 6) {
                person("You", "Owner")
                ForEach(data.people, id: \.name) { person($0.name, $0.role) }
            }
            Divider()
            HStack {
                Button { model.send("open") } label: {
                    HStack {
                        if let image = model.artwork {
                            Image(nsImage: image).resizable().scaledToFill().frame(width: 52, height: 32).clipShape(.rect(cornerRadius: 5))
                        }
                        VStack(alignment: .leading) { Text("127.0.0.1/launch-film").fontWeight(.medium); Text("Main").foregroundStyle(.secondary) }
                    }
                }.buttonStyle(.plain)
                Spacer()
                Button("Edit…") { pageTitle = data.page.heading; form = "Review page" }
            }
            Menu {
                ForEach(["Restricted"] + roles, id: \.self) { role in
                    Button(role == "Restricted" ? "Only invited people" : role) { model.send("access", role) }
                }
            } label: {
                Label(data.access == "Restricted" ? "Only invited people" : "Anyone with the link " + data.access.lowercased(), systemImage: "globe")
            }.buttonSizing(.flexible)
            Button { model.send("copy") } label: { Text("Copy Link").frame(maxWidth: .infinity) }
                .buttonStyle(.borderedProminent).tint(Color(nsColor: .controlAccentColor)).controlSize(.large)
            Text("Local preview · Invitations aren’t sent").foregroundStyle(.secondary).font(.caption)
        }
    }
    private func person(_ name: String, _ role: String) -> some View {
        HStack {
            Text(String(name.prefix(1))).frame(width: 24, height: 24).background(.quaternary, in: Circle())
            Text(name).lineLimit(1); Spacer()
            if role == "Owner" { Text(role).foregroundStyle(.secondary) }
            else {
                Menu(role) {
                    ForEach(roles + ["Remove"], id: \.self) { role in
                        Button(role) { model.send("invite", name, role) }
                    }
                }.fixedSize().menuStyle(.borderlessButton)
            }
        }
    }
}

private struct VersionLabel: View {
    let version: Versions.Version
    let image: NSImage?
    @State private var hovered = false
    var body: some View {
        HStack(spacing: 8) {
            VStack(alignment: .leading, spacing: 2) {
                Text(version.name).font(.system(size: 12.5, weight: .medium)).lineLimit(1)
                Text(version.author).font(.system(size: 11)).foregroundStyle(.secondary).lineLimit(1)
            }
            Spacer(minLength: 0)
            if let image {
                Image(nsImage: image).resizable().scaledToFill().frame(width: 44, height: 25).clipShape(.rect(cornerRadius: 4))
            }
        }.padding(.horizontal, 10).frame(height: 48).contentShape(Rectangle())
            .background(.primary.opacity(hovered ? 0.08 : 0), in: RoundedRectangle(cornerRadius: 8))
            .onHover { hovered = $0 }
    }
}

@MainActor final class VersionsPopover: NSObject, NSPopoverDelegate {
    let popover = NSPopover()
    private var model: VersionModel?
    private var hosting: NSHostingController<VersionsView>?
    private var dismissed = false
    @objc func update(_ json: NSString, anchor: NSView, artwork: NSString, action: @escaping (NSString) -> Void) -> Bool {
        guard !dismissed else { return true }
        guard let state = try? JSONDecoder().decode(Versions.self, from: Data((json as String).utf8)) else { return false }
        if let model {
            model.callback = action
            if model.data != state { model.data = state }
            return true
        }
        let source = VersionModel(state, artwork: artwork as String)
        source.callback = action
        model = source
        let controller = NSHostingController(rootView: VersionsView(model: source))
        controller.sizingOptions = [.preferredContentSize]
        hosting = controller
        popover.delegate = self
        popover.behavior = .transient
        popover.contentViewController = controller
        popover.contentSize = controller.view.fittingSize
        popover.show(relativeTo: anchor.bounds, of: anchor, preferredEdge: .minY)
        return popover.isShown
    }
    func popoverDidClose(_ notification: Notification) {
        dismissed = true
        model?.send("dismiss")
    }
    @objc func invalidate() {
        model?.callback = nil
        popover.delegate = nil
        popover.close()
    }
}

@_cdecl("pm_versions_popover")
@MainActor public func makeVersionsPopover() -> UnsafeMutableRawPointer {
    Unmanaged.passRetained(VersionsPopover()).toOpaque()
}
