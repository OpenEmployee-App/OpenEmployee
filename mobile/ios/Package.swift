// swift-tools-version: 5.9
import PackageDescription

// Run the same decoding and security tests on Linux without importing SwiftUI.
let package = Package(name: "OpenEmployeeContract", platforms:[.macOS(.v13)], targets: [
    .target(name:"OpenEmployee",path:"Sources",
            exclude:["OpenEmployeeApp.swift","OperatorModel.swift","DeviceAPI.swift"]),
    .testTarget(name:"OpenEmployeeTests",dependencies:["OpenEmployee"],path:"Tests")
])
