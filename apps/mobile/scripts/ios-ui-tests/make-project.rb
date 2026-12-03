# Makes SamblUITests.xcodeproj next to this file: one UI-test bundle (AttachPickerUITests.swift)
# that drives the installed app by bundle id, so the app itself is not rebuilt. Runs on the Mac with
# CocoaPods' xcodeproj gem: GEM_HOME=/opt/homebrew/opt/cocoapods/libexec ruby make-project.rb
require 'xcodeproj'

dir = File.expand_path(__dir__)
path = File.join(dir, 'SamblUITests.xcodeproj')
project = Xcodeproj::Project.new(path)
ui = project.new_target(:ui_test_bundle, 'SamblUITests', :ios, '17.0')
ref = project.main_group.new_reference(File.join(dir, 'AttachPickerUITests.swift'))
ui.source_build_phase.add_file_reference(ref)
ui.build_configurations.each do |c|
  s = c.build_settings
  s['PRODUCT_BUNDLE_IDENTIFIER'] = 'dev.sambl.uitests'
  s['SWIFT_VERSION'] = '5.0'
  s['TARGETED_DEVICE_FAMILY'] = '1'
  s['GENERATE_INFOPLIST_FILE'] = 'YES'
  # Simulator only: signed ad hoc, no team.
  s['CODE_SIGN_STYLE'] = 'Manual'
  s['CODE_SIGN_IDENTITY'] = '-'
end
project.save
scheme = Xcodeproj::XCScheme.new
scheme.add_build_target(ui, false)
scheme.add_test_target(ui)
scheme.save_as(path, 'SamblUITests', true)
puts path
