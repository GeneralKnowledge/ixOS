@preconcurrency import RelayFFI
import ForgeAppKit
import ForgeUI
import SwiftUI

/// New Group: a name and members picked from the trusted devices. Each
/// message then goes once to each member, over Relay's encrypted device
/// connections, with no server in between (docs/relay-groups.md).
struct NewGroupView: View {
    let model: ChatModel
    let created: (String) -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var name = ""
    @State private var picked: Set<String> = []
    @State private var working = false
    @State private var error: ForgeFailure?
    @FocusState private var focused: Bool

    private var trimmed: String { name.trimmingCharacters(in: .whitespacesAndNewlines) }
    private var canCreate: Bool { !trimmed.isEmpty && !picked.isEmpty }

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    TextField("Group Name", text: $name)
                        .focused($focused)
                        .accessibilityIdentifier("newGroup.name")
                        .submitLabel(.done)
                }
                Section {
                    let candidates = model.groupCandidates()
                    if candidates.isEmpty {
                        Text("Trust a device or a person's device first, from Devices.")
                            .foregroundStyle(.secondary)
                    }
                    ForEach(candidates, id: \.endpointId) { device in
                        MemberPickRow(
                            name: device.name, person: device.person,
                            picked: picked.contains(device.endpointId)
                        ) {
                            toggle(device.endpointId)
                        }
                        .accessibilityIdentifier("newGroup.member.\(device.endpointId)")
                    }
                } header: {
                    Text("Members")
                } footer: {
                    Text("Only the members' devices can read the group. You can add and remove members later.")
                }
            }
            .navigationTitle("New Group")
            #if os(iOS)
                .navigationBarTitleDisplayMode(.inline)
            #endif
            .forgeFormToolbar(
                id: "newGroup", confirmTitle: "Create", canConfirm: canCreate,
                isWorking: working, hasChanges: !trimmed.isEmpty || !picked.isEmpty,
                cancel: { dismiss() }, confirm: create
            )
            .forgeAlert(failure: $error)
            .onAppear { focused = true }
        }
    }

    private func toggle(_ id: String) {
        if picked.contains(id) { picked.remove(id) } else { picked.insert(id) }
    }

    private func create() {
        guard canCreate, !working else { return }
        working = true
        Task {
            defer { working = false }
            do {
                created(try await model.createGroup(name: trimmed, members: Array(picked)))
            } catch {
                self.error = ChatModel.failure(error, title: "Can't Create the Group")
            }
        }
    }
}

/// A device to pick, as a ForgeUI choice tile.
private struct MemberPickRow: View {
    let name: String
    let person: String?
    let picked: Bool
    let toggle: () -> Void

    var body: some View {
        Button(action: toggle) {
            VStack(alignment: .leading) {
                Text(name)
                if let person {
                    Text("\(person)'s").font(.caption).foregroundStyle(.secondary)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        // ForgeUI's choice: the chosen look, a 44-point tap, "Selected".
        .buttonStyle(.forgeChoice(isSelected: picked, shape: .tile))
    }
}

/// A group's members, and for its admin Add Members, Remove and Rename;
/// Leave Group for everyone, and Delete Conversation once left.
struct GroupInfoView: View {
    let model: ChatModel
    let conversationId: String
    /// Called once the conversation is deleted, before this closes.
    var onDeleted: () -> Void = {}
    @Environment(\.dismiss) private var dismiss
    @State private var group: RelayGroup?
    @State private var loaded = false
    @State private var adding = false
    @State private var renaming = false
    @State private var confirmingLeave = false
    @State private var confirmingDelete = false
    @State private var deleting = false

    var body: some View {
        NavigationStack {
            content
                .navigationTitle(group?.name ?? String(localized: "Group"))
                #if os(iOS)
                    .navigationBarTitleDisplayMode(.inline)
                #endif
                .toolbar {
                    ToolbarItem(placement: .confirmationAction) {
                        Button("Done") { dismiss() }
                            .disabled(deleting)
                            .accessibilityIdentifier("groupInfo.done")
                    }
                }
                .task { await reload() }
                // A delete under way finishes here, so the conversation
                // behind closes after it.
                .forgeSwipeGuard(deleting)
                .sheet(isPresented: $adding) {
                    if let group {
                        AddMembersView(model: model, group: group) { updated in
                            self.group = updated
                            adding = false
                        }
                    }
                }
                .forgeRename(
                    "Rename Group", isPresented: $renaming, name: group?.name ?? "", id: "groupInfo.rename"
                ) { name in
                    await rename(to: name)
                }
                .confirmationDialog(
                    "Leave this group?", isPresented: $confirmingLeave, titleVisibility: .visible
                ) {
                    Button("Leave Group", role: .destructive) { leave() }
                        .accessibilityIdentifier("groupInfo.leaveConfirm")
                } message: {
                    if let next = nextAdmin {
                        Text("You won't get its messages any more, and \(next) becomes its admin. The conversation stays on this device.")
                    } else {
                        Text("You won't get its messages any more. The conversation stays on this device.")
                    }
                }
                .confirmationDialog(
                    "Delete this conversation?", isPresented: $confirmingDelete, titleVisibility: .visible
                ) {
                    Button("Delete Conversation", role: .destructive) { delete() }
                        .accessibilityIdentifier("groupInfo.deleteConfirm")
                } message: {
                    Text("Its messages are deleted from this device.")
                }
        }
    }

    /// Who becomes admin when this device, the admin, leaves: the next
    /// member in the list (Relay hands the group over the same way).
    private var nextAdmin: String? {
        guard let group, group.isAdmin else { return nil }
        return group.members.first { !$0.isMe }?.name
    }

    @ViewBuilder private var content: some View {
        if let group {
            List {
                if group.left {
                    Section {
                        Text("You're no longer in this group. Its messages stay here, read-only.")
                            .foregroundStyle(.secondary)
                    }
                }
                Section {
                    ForEach(group.members, id: \.endpointId) { member in
                        MemberRow(member: member, isAdmin: member.endpointId == group.admin)
                            .accessibilityIdentifier("groupInfo.member.\(member.endpointId)")
                            .forgeRowActions {
                                if group.isAdmin && !group.left && !member.isMe {
                                    Button("Remove", systemImage: "person.badge.minus", role: .destructive) {
                                        remove(member)
                                    }
                                    .accessibilityIdentifier("groupInfo.remove.\(member.endpointId)")
                                }
                            }
                    }
                } header: {
                    Text("\(group.members.count) Members")
                } footer: {
                    Text("Each message goes to each member's device over an encrypted connection. For a member who is away, an encrypted copy can wait in their mailbox, which can't read it.")
                }
                if group.isAdmin && !group.left {
                    Section {
                        Button("Add Members", systemImage: "person.badge.plus") { adding = true }
                            .accessibilityIdentifier("groupInfo.add")
                        Button("Rename Group", systemImage: "pencil") { renaming = true }
                            .accessibilityIdentifier("groupInfo.renameButton")
                    }
                }
                if !group.left {
                    Section {
                        Button("Leave Group", systemImage: "rectangle.portrait.and.arrow.right", role: .destructive) {
                            confirmingLeave = true
                        }
                        .accessibilityIdentifier("groupInfo.leave")
                    }
                } else {
                    Section {
                        if deleting {
                            HStack {
                                Text("Deleting…").foregroundStyle(.secondary)
                                Spacer()
                                ProgressView()
                            }
                        } else {
                            Button("Delete Conversation", systemImage: "trash", role: .destructive) {
                                confirmingDelete = true
                            }
                            .accessibilityIdentifier("groupInfo.delete")
                        }
                    }
                }
            }
        } else if loaded {
            ForgeStateView.failed("Can't Open the Group", message: "This group isn't on this device any more.")
        } else {
            ForgeStateView.loading()
        }
    }

    private func reload() async {
        group = await model.group(conversationId)
        loaded = true
    }

    private func remove(_ member: RelayGroupMember) {
        guard let group else { return }
        Task {
            if let updated = await model.removeGroupMember(group, member.endpointId) {
                self.group = updated
            }
        }
    }

    /// Nil once renamed; otherwise why not, shown under the field.
    private func rename(to name: String) async -> String? {
        guard let group else { return nil }
        let name = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !name.isEmpty else { return String(localized: "Give the group a name.") }
        switch await model.renameGroup(group, name) {
        case .success(let updated):
            self.group = updated
            return nil
        case .failure(let reason):
            return reason.message
        }
    }

    private func leave() {
        guard let group else { return }
        Task {
            await model.leaveGroup(group)
            await reload()
        }
    }

    private func delete() {
        guard !deleting else { return }
        deleting = true
        Task {
            defer { deleting = false }
            if await model.deleteGroup(conversationId) {
                onDeleted()
                dismiss()
            }
        }
    }
}

/// One member: its name, and whether it is you, the admin, or a device
/// this one hasn't paired with (introduced by the admin: group messages
/// only).
private struct MemberRow: View {
    let member: RelayGroupMember
    let isAdmin: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(member.isMe ? String(localized: "\(member.name) (You)") : member.name)
            if let detail {
                Text(detail).font(.caption).foregroundStyle(.secondary)
            }
        }
        .accessibilityElement(children: .combine)
    }

    private var detail: String? {
        var parts: [String] = []
        if isAdmin { parts.append(String(localized: "Admin")) }
        if !member.isMe && !member.trusted {
            parts.append(String(localized: "Not paired with this iPhone: group messages only"))
        }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }
}

/// Add Members: trusted devices not in the group yet.
private struct AddMembersView: View {
    let model: ChatModel
    let group: RelayGroup
    let added: (RelayGroup) -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var picked: Set<String> = []
    @State private var working = false

    var body: some View {
        NavigationStack {
            Form {
                let inGroup = Set(group.members.map(\.endpointId))
                let candidates = model.groupCandidates().filter { !inGroup.contains($0.endpointId) }
                if candidates.isEmpty {
                    Text("Every trusted device is in this group already.")
                        .foregroundStyle(.secondary)
                }
                ForEach(candidates, id: \.endpointId) { device in
                    MemberPickRow(
                        name: device.name, person: device.person,
                        picked: picked.contains(device.endpointId)
                    ) {
                        if picked.contains(device.endpointId) {
                            picked.remove(device.endpointId)
                        } else {
                            picked.insert(device.endpointId)
                        }
                    }
                    .accessibilityIdentifier("addMembers.member.\(device.endpointId)")
                }
            }
            .navigationTitle("Add Members")
            #if os(iOS)
                .navigationBarTitleDisplayMode(.inline)
            #endif
            .forgeFormToolbar(
                id: "addMembers", confirmTitle: "Add", canConfirm: !picked.isEmpty,
                isWorking: working, hasChanges: !picked.isEmpty, cancel: { dismiss() }, confirm: add
            )
        }
    }

    private func add() {
        guard !picked.isEmpty, !working else { return }
        working = true
        Task {
            defer { working = false }
            if let updated = await model.addGroupMembers(group, Array(picked)) {
                added(updated)
            }
        }
    }
}
