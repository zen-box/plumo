import SwiftUI
import VisionKit
import AVFoundation

struct ScanPairButton: View {
    @Binding var secret: String
    @State private var scanning = false
    var body: some View {
        Button("扫描配对二维码", systemImage: "qrcode.viewfinder") { scanning = true }
            .sheet(isPresented: $scanning) { PairScanner { secret = $0 } }
    }
}

struct PairScanner: View {
    let accept: (String) -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var ready = false
    @State private var problem: String?

    var body: some View {
        NavigationStack {
            Group {
                if let problem {
                    ContentUnavailableView("无法扫码", systemImage: "qrcode.viewfinder", description: Text(problem))
                } else if ready {
                    Camera { value in
                        guard let value, value.utf8.count <= 512, value.hasPrefix("plumo://pair?"),
                              let items = URLComponents(string: value)?.queryItems,
                              items.contains(where: { $0.name == "v" && $0.value == "2" }),
                              items.contains(where: { $0.name == "s" && $0.value?.isEmpty == false }),
                              let code = items.first(where: { $0.name == "c" })?.value,
                              code.utf8.count == 6, code.utf8.allSatisfy({ (48...57).contains($0) }) else {
                            problem = value == nil ? "相机不可用，请手动输入配对码。" : "没有识别到 Plumo 配对二维码。"
                            return
                        }
                        accept(value)
                        dismiss()
                    }
                } else { ProgressView() }
            }
            .navigationTitle("扫描配对二维码").navigationBarTitleDisplayMode(.inline)
            .toolbar { Button("取消") { dismiss() } }
            .task {
                guard DataScannerViewController.isSupported, await AVCaptureDevice.requestAccess(for: .video),
                      DataScannerViewController.isAvailable else {
                    problem = "请在系统设置中允许相机访问，或返回手动输入配对码。"
                    return
                }
                ready = true
            }
        }
    }

    private struct Camera: UIViewControllerRepresentable {
        let receive: (String?) -> Void
        func makeCoordinator() -> Coordinator { Coordinator(receive) }
        func makeUIViewController(context: Context) -> DataScannerViewController {
            let scanner = DataScannerViewController(recognizedDataTypes: [.barcode(symbologies: [.qr])],
                                                    recognizesMultipleItems: false, isHighlightingEnabled: true)
            scanner.delegate = context.coordinator
            Task { @MainActor [weak scanner] in
                guard let scanner, let delegate = scanner.delegate as? Coordinator else { return }
                do { try scanner.startScanning() } catch { delegate.end(nil) }
            }
            return scanner
        }
        func updateUIViewController(_ scanner: DataScannerViewController, context: Context) {}
        static func dismantleUIViewController(_ scanner: DataScannerViewController, coordinator: Coordinator) {
            scanner.delegate = nil
            scanner.stopScanning()
        }
        @MainActor final class Coordinator: NSObject, DataScannerViewControllerDelegate {
            private var receive: ((String?) -> Void)?
            init(_ receive: @escaping (String?) -> Void) { self.receive = receive }
            func end(_ value: String?) {
                let callback = receive
                receive = nil
                callback?(value)
            }
            func dataScanner(_ dataScanner: DataScannerViewController, didAdd addedItems: [RecognizedItem], allItems: [RecognizedItem]) {
                for case let .barcode(item) in addedItems {
                    if let value = item.payloadStringValue { end(value); return }
                }
            }
            func dataScanner(_ dataScanner: DataScannerViewController, becameUnavailableWithError error: DataScannerViewController.ScanningUnavailable) {
                end(nil)
            }
        }
    }
}
