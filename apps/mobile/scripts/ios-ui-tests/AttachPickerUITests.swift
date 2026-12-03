// Taps through the Attach sheet of the installed Release app in the iOS Simulator and checks that
// the system pickers come up (the iPhone bug of 2026-12-01: Photo library did nothing while the
// sheet's Modal was still on screen). verify-ios-simulator-smoke.mjs pairs the app and opens a
// plan's chat first, then runs one test at a time and leaves each picker open for its screenshot.
// Environment (TEST_RUNNER_ prefix in xcodebuild's): SAMBL_BUNDLE_ID, SAMBL_SHOT_DIR.
import XCTest

final class AttachPickerUITests: XCTestCase {
  private let env = ProcessInfo.processInfo.environment
  private lazy var app = XCUIApplication(bundleIdentifier: env["SAMBL_BUNDLE_ID"] ?? "dev.sambl.app")

  override func setUp() {
    continueAfterFailure = false
    app.activate()
  }

  private func element(_ id: String) -> XCUIElement {
    app.descendants(matching: .any).matching(identifier: id).firstMatch
  }

  /// Words the system pickers show (photo picker, document picker), on buttons, titles or tabs.
  private let pickerWords = ["Cancel", "Close", "Photos", "Collections", "Albums", "Recents", "Browse", "Shared"]

  private func pickerShown() -> [String] {
    pickerWords.filter { w in app.buttons[w].exists || app.staticTexts[w].exists || app.navigationBars[w].exists || app.tabBars.buttons[w].exists }
  }

  /// A picker an earlier test left open goes first.
  private func closeOpenPicker() {
    for word in ["Cancel", "Close"] where app.buttons[word].exists {
      app.buttons[word].firstMatch.tap()
      sleep(2)
      return
    }
  }

  private func shot(_ name: String) {
    let png = XCUIScreen.main.screenshot().pngRepresentation
    let attachment = XCTAttachment(data: png, uniformTypeIdentifier: "public.png")
    attachment.name = name
    attachment.lifetime = .keepAlways
    add(attachment)
    if let dir = env["SAMBL_SHOT_DIR"] {
      try? png.write(to: URL(fileURLWithPath: dir).appendingPathComponent("\(name).png"))
    }
  }

  /// Paperclip, then `source` in the sheet; the sheet must be gone afterwards.
  private func choose(_ source: String) -> [String] {
    closeOpenPicker()
    let clip = element("composer-attach")
    XCTAssertTrue(clip.waitForExistence(timeout: 30), "no paperclip on the chat screen:\n\(app.debugDescription)")
    let before = pickerShown()
    clip.tap()
    let choice = element("composer-attach-sheet-\(source)")
    XCTAssertTrue(choice.waitForExistence(timeout: 10), "the Attach sheet did not open:\n\(app.debugDescription)")
    shot("sheet-\(source)")
    choice.tap()
    let gone = NSPredicate(format: "exists == false")
    let wait = XCTWaiter.wait(for: [expectation(for: gone, evaluatedWith: choice)], timeout: 10)
    XCTAssertEqual(wait, .completed, "the Attach sheet did not close")
    return before
  }

  private func waitForPicker(_ label: String, before: [String]) {
    let end = Date().addingTimeInterval(20)
    var fresh: [String] = []
    while Date() < end {
      fresh = pickerShown().filter { !before.contains($0) }
      if !fresh.isEmpty { break }
      usleep(500_000)
    }
    print("SAMBL picker words for \(label): \(fresh)")
    XCTAssertFalse(fresh.isEmpty, "no \(label) appeared:\n\(app.debugDescription)")
    sleep(2)
  }

  func testPhotoLibrary() {
    let before = choose("library")
    waitForPicker("photo picker", before: before)
    shot("photo-picker")
  }

  func testFiles() {
    let before = choose("files")
    waitForPicker("document picker", before: before)
    shot("files-picker")
  }

  /// The simulator has no camera, and expo-image-picker aborts the app when asked for one there
  /// (UIImagePickerController setSourceType:), so Camera is only checked to be offered.
  func testCameraOffered() {
    closeOpenPicker()
    let clip = element("composer-attach")
    XCTAssertTrue(clip.waitForExistence(timeout: 30), "no paperclip on the chat screen:\n\(app.debugDescription)")
    clip.tap()
    XCTAssertTrue(element("composer-attach-sheet-camera").waitForExistence(timeout: 10), "no Camera in the Attach sheet:\n\(app.debugDescription)")
    shot("sheet-camera")
    // The sheet's own Cancel closes it again.
    app.buttons["Cancel"].firstMatch.tap()
  }
}
