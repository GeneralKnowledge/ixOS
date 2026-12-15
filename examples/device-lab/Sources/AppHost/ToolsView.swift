@preconcurrency import ForgeFFI
import SwiftUI

/// The Tools tab: what a phone sitting needs (the checks, whether the test
/// servers are up, recent logs), then experiments and developer checks.
struct ToolsView: View {
    let model: LabModel
    @State private var transfers = TransferTestModel()
    @State private var sensorLab = SensorLabModel.live()
    @State private var aiLab = AiLabModel(
        lab: AiLab(model: ForgeAppleModel()), structured: AiLabStructured.run)
    @State private var llamaLab = LlamaLabModel()
    @State private var kernelLab = KernelLabModel(runner: KernelLabView.runner)
    @State private var pythonLab = PythonLabModel.live()
    @State private var harness = BonsaiHarnessModel.live()
    @State private var thinkItThrough = ThinkItThroughModel.live()
    @State private var a2uiLab = A2uiLabModel()
    @State private var talk = VoiceChatModel.live()

    var body: some View {
        List {
            Section {
                NavigationLink {
                    PhoneChecksView()
                } label: {
                    Label("Checks", systemImage: "checklist")
                }
                .accessibilityIdentifier("tools.checks")
            } footer: {
                Text("The next phone sitting's checks: tick each one here and share the results.")
            }
            Section {
                NavigationLink {
                    ServersView()
                } label: {
                    Label("Servers", systemImage: "server.rack")
                }
                .accessibilityIdentifier("tools.servers")
            } footer: {
                Text("Whether the chat server and the take server answer from this phone.")
            }
            Section {
                NavigationLink {
                    LogsView()
                } label: {
                    Label("Logs", systemImage: "text.alignleft")
                }
                .accessibilityIdentifier("tools.logs")
            } footer: {
                Text("What Device Lab and its apps logged recently, to read or share without a cable.")
            }
            Section {
                NavigationLink {
                    SensorLabView(model: sensorLab)
                } label: {
                    Label("Spatial Sensor Lab", systemImage: "move.3d")
                }
                .accessibilityIdentifier("tools.sensorLab")
            } footer: {
                Text("The phone in 3D as you turn it, and the magnetic field around it: strength, direction and change from a baseline.")
            }
            Section {
                NavigationLink {
                    AiLabView(model: aiLab)
                } label: {
                    Label("AI Lab", systemImage: "sparkles")
                }
                .accessibilityIdentifier("dashboard.aiLab")
            } footer: {
                Text("Experiments with Apple's on-device model: speed, Stop, structured output.")
            }
            Section {
                NavigationLink {
                    VoiceChatView(model: talk)
                        .onAppear { talk.bonsai = harness }
                } label: {
                    Label("Talk", systemImage: "waveform")
                }
                .accessibilityIdentifier("tools.talk")
            } footer: {
                Text("A hands-free spoken conversation with Apple's model or Bonsai: talk over it, and it can cut in or speak up on its own. Say \"Bonsai, write…\" to hand Bonsai a project.")
            }
            Section {
                NavigationLink {
                    LlamaLabView(model: llamaLab)
                } label: {
                    Label("Bonsai on iPhone", systemImage: "cpu")
                }
                .accessibilityIdentifier("tools.llamaLab")
            } footer: {
                Text("Download a ternary Bonsai model and run it on this phone with llama.cpp, in AI Lab.")
            }
            Section {
                NavigationLink {
                    KernelLabView(model: kernelLab)
                } label: {
                    Label("Kernel Lab", systemImage: "gauge.with.dots.needle.67percent")
                }
                .accessibilityIdentifier("tools.kernelLab")
            } footer: {
                Text("Time our own Metal kernels for Bonsai's ternary weights on this phone's GPU, against llama.cpp's.")
            }
            Section {
                NavigationLink {
                    PythonLabView(model: pythonLab)
                } label: {
                    Label("Python Lab", systemImage: "chevron.left.forwardslash.chevron.right")
                }
                .accessibilityIdentifier("tools.pythonLab")
            } footer: {
                Text("Write a Python script and run it on this phone with CPython.")
            }
            Section {
                NavigationLink {
                    BonsaiHarnessView(model: harness, pythonLab: pythonLab)
                } label: {
                    Label("Bonsai Harness", systemImage: "hammer")
                }
                .accessibilityIdentifier("tools.bonsaiHarness")
            } footer: {
                Text("Give Bonsai a Python task: it writes, runs and fixes the code on this phone, and the harness checks the result.")
            }
            Section {
                NavigationLink {
                    ThinkItThroughView(model: thinkItThrough)
                } label: {
                    Label("Think It Through", systemImage: "brain")
                }
                .accessibilityIdentifier("tools.thinkItThrough")
            } footer: {
                Text("Ask Bonsai a question and watch (and hear) it plan, check its answer in Python, fix it and try other ways. Each technique has a switch.")
            }
            Section {
                NavigationLink {
                    A2uiLabHome(readingPlan: a2uiLab, harness: harness.harness)
                } label: {
                    Label("A2UI Lab", systemImage: "rectangle.3.group")
                }
                .accessibilityIdentifier("tools.a2uiLab")
            } footer: {
                Text("Agent proposals drawn natively from A2UI messages: a reading plan, Commonplace folders, a Soundscape playlist and the Bonsai result card. The app checks each one and applies it only when you confirm.")
            }
            Section {
                NavigationLink {
                    TransferTestView(model: transfers)
                } label: {
                    Label("Background Downloads", systemImage: "arrow.down.circle")
                }
                .accessibilityIdentifier("dashboard.transfers")
            } footer: {
                Text("Downloads that keep going after you leave the app.")
            }
            Section {
                NavigationLink {
                    CrashTestView(model: model)
                } label: {
                    Label("Crash Test", systemImage: "exclamationmark.triangle")
                }
                .accessibilityIdentifier("dashboard.crashTest")
            } footer: {
                Text("For developers: crash the app on purpose to check crash reports.")
            }
        }
        .groupedList()
        .navigationTitle("Tools")
    }
}
