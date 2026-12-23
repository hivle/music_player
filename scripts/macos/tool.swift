// What scripts/report-macos.sh needs from the system and the shell has no
// command for.
//   tool access             what this process may do, and the screens
//   tool all                every window on the screen, of all apps
//   tool wins PID           the process's windows, also hidden ones:
//                           number layer x y width height onscreen|hidden
//   tool click X Y          a click there (points from the top left)
//   tool move X Y           only moves the pointer
//   tool key CODE [cmd]     a key by its virtual key code
import AppKit
import ApplicationServices
import CoreGraphics
import Foundation

let args = CommandLine.arguments
let command = args.count > 1 ? args[1] : ""

func number(_ i: Int) -> Double {
    return args.count > i ? (Double(args[i]) ?? 0) : 0
}

func list(_ pid: Int?) {
    // (Nothing = all of them. Swift may not know the name of an option
    // whose value is 0.)
    let options: CGWindowListOption = pid == nil ? .optionOnScreenOnly : []
    let all = CGWindowListCopyWindowInfo(options, kCGNullWindowID) as? [[String: Any]] ?? []
    for w in all {
        func value(_ key: CFString) -> Int {
            return (w[key as String] as? NSNumber)?.intValue ?? 0
        }
        if let p = pid, value(kCGWindowOwnerPID) != p { continue }
        let bounds = w[kCGWindowBounds as String] as? [String: Any] ?? [:]
        let b = ["X", "Y", "Width", "Height"].map { (bounds[$0] as? NSNumber)?.intValue ?? 0 }
        var line = "\(value(kCGWindowNumber)) \(value(kCGWindowLayer)) \(b[0]) \(b[1]) \(b[2]) \(b[3])"
        line += value(kCGWindowIsOnscreen) != 0 ? " onscreen" : " hidden"
        if pid == nil {
            let owner = w[kCGWindowOwnerName as String] as? String ?? "?"
            let name = w[kCGWindowName as String] as? String ?? ""
            line += " \(owner) (\(value(kCGWindowOwnerPID))) '\(name)'"
        }
        print(line)
    }
}

func mouse(_ type: CGEventType, _ at: CGPoint) {
    let source = CGEventSource(stateID: .hidSystemState)
    let e = CGEvent(
        mouseEventSource: source, mouseType: type, mouseCursorPosition: at, mouseButton: .left)
    if type != .mouseMoved {
        e?.setIntegerValueField(.mouseEventClickState, value: 1)
    }
    e?.post(tap: .cghidEventTap)
    usleep(120_000)
}

switch command {
case "access":
    print("accessibility: \(AXIsProcessTrusted())")
    print("post events: \(CGPreflightPostEventAccess())")
    print("record the screen: \(CGPreflightScreenCaptureAccess())")
    for s in NSScreen.screens {
        print("screen: \(s.frame), free \(s.visibleFrame), scale \(s.backingScaleFactor)")
    }
case "all":
    list(nil)
case "wins":
    list(Int(number(2)))
case "move":
    mouse(.mouseMoved, CGPoint(x: number(2), y: number(3)))
case "click":
    let at = CGPoint(x: number(2), y: number(3))
    mouse(.mouseMoved, at)
    mouse(.leftMouseDown, at)
    mouse(.leftMouseUp, at)
case "key":
    for down in [true, false] {
        let e = CGEvent(
            keyboardEventSource: nil, virtualKey: CGKeyCode(number(2)), keyDown: down)
        e?.flags = args.contains("cmd") ? .maskCommand : []
        e?.post(tap: .cghidEventTap)
        usleep(80_000)
    }
default:
    print("tool: unknown command \(command)")
    exit(2)
}
