// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "BeixiaoguoCore",
    platforms: [.iOS(.v15)],
    products: [.library(name: "BeixiaoguoCore", targets: ["BeixiaoguoCore"])],
    targets: [
        .systemLibrary(name: "BeixiaoguoCoreC", path: "include"),
        .target(
            name: "BeixiaoguoCore",
            dependencies: ["BeixiaoguoCoreC"],
            path: "ios/Sources/BeixiaoguoCore"
        )
    ]
)
