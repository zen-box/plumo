import Foundation
#if canImport(SwiftUI)
import SwiftUI
import Charts
#endif

struct ReaderDiagram {
    struct Edge {
        let from: Int
        let to: Int
        let label: String
        let dashed: Bool
        let directed: Bool
    }
    struct Slice: Identifiable {
        let id: String
        let value: Double
    }
    struct GanttTask {
        let section: String
        let label: String
        let meta: String
    }
    var tasks: [GanttTask] = []
    var groups: [Int: String] = [:]
    var title = ""
    var slices: [Slice] = []
    var labels: [String] = []
    var edges: [Edge] = []
    var sequence = false
    var horizontal = false
    var reverse = false

    private static let node = ReaderPattern(#"^([\w.-]+|\[\*\])(?:[\[({]+\"?(.+?)\"?[\])}]+)?$"#)
    private static let actor = ReaderPattern(#"^(?:participant|actor)\s+(\S+)(?:\s+as\s+(.+))?$"#)
    private static let arrow = ReaderPattern(#"(?:--\s+(.+?)\s+-->|-->>?|->>?|-\.->|==>|---)(?:\|([^|]+)\|)?"#)

    init?(_ code: String) {
        guard code.utf8.count < 16_384 else { return nil }
        let lines = code.split(whereSeparator: { $0.isNewline || $0 == ";" })
            .map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty && !$0.hasPrefix("%%") }
        guard let header = lines.first, let type = header.split(separator: " ").first else { return nil }
        if type == "gantt" {
            var section = "默认"
            for line in lines.dropFirst() {
                if line.hasPrefix("title ") { title = line.dropFirst(6).trimmingCharacters(in: .whitespaces) }
                else if line.hasPrefix("section ") { section = line.dropFirst(8).trimmingCharacters(in: .whitespaces) }
                else if line.hasPrefix("dateFormat") || line.hasPrefix("axisFormat") { continue }
                else if let colon = line.firstIndex(of: ":") {
                    tasks.append(GanttTask(section: section, label: line[..<colon].trimmingCharacters(in: .whitespaces),
                                           meta: line[line.index(after: colon)...].trimmingCharacters(in: .whitespaces)))
                }
            }
            guard !tasks.isEmpty else { return nil }
            return
        }
        if type == "pie" {
            if let range = header.range(of: "title ") { title = String(header[range.upperBound...]) }
            for line in lines.dropFirst() {
                if line.hasPrefix("title ") { title = String(line.dropFirst(6)); continue }
                let pair = line.split(separator: ":", maxSplits: 1)
                guard pair.count == 2, let value = Double(pair[1].trimmingCharacters(in: .whitespaces)),
                      value > 0, value.isFinite else { continue }
                let key = pair[0].trimmingCharacters(in: .whitespaces).trimmingCharacters(in: CharacterSet(charactersIn: "\""))
                if let i = slices.firstIndex(where: { $0.id == key }) {
                    let sum = slices[i].value + value
                    guard sum.isFinite else { return nil }
                    slices[i] = Slice(id: key, value: sum)
                } else { slices.append(Slice(id: key, value: value)) }
            }
            guard !slices.isEmpty else { return nil }
            return
        }
        guard ["graph", "flowchart", "stateDiagram-v2", "stateDiagram", "sequenceDiagram"].contains(type) else { return nil }
        sequence = type == "sequenceDiagram"
        horizontal = header.hasSuffix("LR") || header.hasSuffix("RL")
        reverse = header.hasSuffix("RL") || header.hasSuffix("BT")
        var names: [String: Int] = [:]
        var group: String?
        func register(_ key: String, _ label: String) -> Int {
            if let index = names[key] {
                if !label.isEmpty { labels[index] = label }
                return index
            }
            names[key] = labels.count
            labels.append(label.isEmpty ? key : label)
            return labels.count - 1
        }
        for line in lines.dropFirst() {
            if line.hasPrefix("subgraph ") {
                group = line.dropFirst(9).trimmingCharacters(in: CharacterSet(charactersIn: " \""))
                continue
            }
            if line == "end" { group = nil; continue }
            if let participant = Self.actor.match(line) {
                _ = register(participant[1], participant[2])
                continue
            }
            let parts = line.split(separator: ":", maxSplits: 1)
            guard let path = parts.first else { return nil }
            let text = String(path)
            let arrows = Self.arrow.regex.matches(in: text, range: NSRange(text.startIndex..., in: text))
            guard !arrows.isEmpty else { return nil }
            var start = text.startIndex
            var previous = 0
            for index in 0...arrows.count {
                let range = index < arrows.count ? Range(arrows[index].range, in: text) : nil
                let token = text[start..<(range?.lowerBound ?? text.endIndex)].trimmingCharacters(in: .whitespaces)
                guard let m = Self.node.match(token) else { return nil }
                let key = m[1] == "[*]" ? (index == 0 ? "起点" : "终点") : m[1]
                let current = register(key, m[2])
                if let group { groups[current] = group }
                if index > 0 {
                    let arrow = arrows[index - 1]
                    var label = parts.count == 2 ? parts[1].trimmingCharacters(in: .whitespaces) : ""
                    for group in 1...2 {
                        if let r = Range(arrow.range(at: group), in: text) { label = String(text[r]) }
                    }
                    guard current != previous, labels.count <= 48, edges.count < 80 else { return nil }
                    let dashed = Range(arrow.range, in: text).map { text[$0].hasPrefix(sequence ? "--" : "-.") } ?? false
                    let directed = Range(arrow.range, in: text).map { !text[$0].hasPrefix("---") } ?? true
                    edges.append(Edge(from: previous, to: current, label: label, dashed: dashed, directed: directed))
                }
                previous = current
                if let range { start = range.upperBound }
            }
        }
        guard !edges.isEmpty, labels.count <= 48 else { return nil }
    }

    // Breadth-first levels keep siblings side by side; seed cyclic components in source order.
    func positions() -> [CGPoint] {
        var levels = Array(repeating: -1, count: labels.count)
        var queue = labels.indices.filter { i in !edges.contains(where: { $0.to == i }) }
        for i in queue { levels[i] = 0 }
        while !queue.isEmpty || levels.contains(-1) {
            if queue.isEmpty, let next = levels.firstIndex(of: -1) {
                queue.append(next)
                levels[next] = (levels.max() ?? -1) + 1
            }
            let parent = queue.removeFirst()
            for edge in edges where edge.from == parent && levels[edge.to] == -1 {
                levels[edge.to] = levels[parent] + 1
                queue.append(edge.to)
            }
        }
        let last = levels.max() ?? 0
        let groups = Dictionary(grouping: labels.indices, by: { levels[$0] })
        let width = groups.values.map(\.count).max() ?? 1
        return labels.indices.map { index in
            if sequence { return CGPoint(x: CGFloat(index) * 156 + 66, y: 30) }
            let level = levels[index]
            let siblings = groups[level] ?? []
            let lane = CGFloat(siblings.firstIndex(of: index) ?? 0) + CGFloat(width - siblings.count) / 2
            let step = CGFloat(reverse ? last - level : level)
            return CGPoint(x: 66 + (horizontal ? step * 192 : lane * 138), y: 30 + (horizontal ? lane * 86 : step * 100))
        }
    }
}

#if canImport(SwiftUI)
struct DiagramView: View {
    let diagram: ReaderDiagram

    var body: some View {
        if !diagram.tasks.isEmpty {
            VStack(alignment: .leading, spacing: 8) {
                if !diagram.title.isEmpty { Text(diagram.title).font(.headline) }
                ForEach(diagram.tasks.indices, id: \.self) { index in
                    let task = diagram.tasks[index]
                    let colors: [Color] = [.teal, .blue, .orange, .indigo, .pink]
                    let tint = colors[index % colors.count]
                    HStack(alignment: .firstTextBaseline) {
                        Text(verbatim: task.section).font(.caption).foregroundStyle(.secondary).frame(width: 72, alignment: .leading)
                        VStack(alignment: .leading, spacing: 3) {
                            Text(verbatim: task.label).font(.subheadline.weight(.medium))
                            Text(verbatim: task.meta).font(.caption.monospacedDigit()).foregroundStyle(.secondary)
                        }.frame(maxWidth: .infinity, alignment: .leading).padding(8)
                            .background(tint.opacity(0.15)).overlay(alignment: .leading) { Rectangle().fill(tint).frame(width: 4) }
                            .clipShape(RoundedRectangle(cornerRadius: 5))
                    }.accessibilityElement(children: .combine)
                }
            }
        } else if !diagram.slices.isEmpty {
            if !diagram.title.isEmpty { Text(diagram.title).font(.headline) }
            Chart(diagram.slices) { slice in
                SectorMark(angle: .value("数值", slice.value), angularInset: 1)
                    .foregroundStyle(by: .value("分类", slice.id))
            }.frame(height: 220)
        } else {
            let points = diagram.positions()
            let margin: CGFloat = diagram.groups.isEmpty ? 0 : 20
            let width = (points.map(\.x).max() ?? 0) + 66
            let height = diagram.sequence ? CGFloat(diagram.edges.count) * 62 + 65 : (points.map(\.y).max() ?? 0) + 30
            ScrollView(.horizontal) {
                ZStack(alignment: .topLeading) {
                    Canvas { context, _ in
                        if diagram.sequence {
                            for point in points {
                                var line = Path()
                                line.move(to: point)
                                line.addLine(to: CGPoint(x: point.x, y: height))
                                context.stroke(line, with: .color(.secondary), style: StrokeStyle(dash: [4, 4]))
                            }
                        }
                        for (index, edge) in diagram.edges.enumerated() {
                            draw(edge, index: index, points: points, context: &context)
                        }
                    }
                    ForEach(diagram.labels.indices, id: \.self) { index in
                        Text(verbatim: diagram.labels[index]).font(.subheadline).lineLimit(2).minimumScaleFactor(0.65)
                            .frame(width: 112, height: 44)
                            .background(.background, in: RoundedRectangle(cornerRadius: 7))
                            .overlay(RoundedRectangle(cornerRadius: 7).stroke(Color.teal))
                            .overlay(alignment: .top) {
                                if let group = diagram.groups[index] {
                                    Text(verbatim: group).font(.caption2).lineLimit(1).offset(y: -18)
                                }
                            }
                            .position(points[index])
                    }
                }.frame(width: width, height: height).padding(.top, margin)
            }.defaultScrollAnchor(.center)
        }
    }

    private func draw(_ edge: ReaderDiagram.Edge, index: Int, points: [CGPoint], context: inout GraphicsContext) {
        var a = points[edge.from]
        var b = points[edge.to]
        if diagram.sequence {
            a.y = 94 + CGFloat(index) * 62
            b.y = a.y
        }
        let dx = b.x - a.x
        let dy = b.y - a.y
        let ratio = diagram.sequence ? 0 : 1 / max(abs(dx) / 56, abs(dy) / 22)
        let end = CGPoint(x: b.x - dx * ratio, y: b.y - dy * ratio)
        var line = Path()
        line.move(to: CGPoint(x: a.x + dx * ratio, y: a.y + dy * ratio))
        line.addLine(to: end)
        context.stroke(line, with: .color(.secondary), style: StrokeStyle(lineWidth: 1.5, dash: edge.dashed ? [5, 3] : []))
        let angle = atan2(dy, dx)
        var tip = Path()
        for offset in [CGFloat(-0.45), 0.45] {
            tip.move(to: end)
            tip.addLine(to: CGPoint(x: end.x - 9 * cos(angle + offset), y: end.y - 9 * sin(angle + offset)))
        }
        if edge.directed { context.stroke(tip, with: .color(.secondary), lineWidth: 2) }
        let label = CGPoint(x: (a.x + b.x) / 2 + (dx == 0 ? 20 : 0), y: (a.y + b.y) / 2 - (dx == 0 ? 0 : 12))
        context.draw(Text(verbatim: edge.label).font(.caption), at: label)
    }
}
#endif
