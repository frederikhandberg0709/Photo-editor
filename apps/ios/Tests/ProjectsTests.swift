import XCTest
@testable import PhotoEditor

final class ProjectsTests: XCTestCase {
    private var dataDir: URL!

    override func setUp() {
        super.setUp()
        dataDir = TestSupport.makeTempDirectory("projects")
    }

    override func tearDown() {
        try? FileManager.default.removeItem(at: dataDir)
        super.tearDown()
    }

    func testCreateRenameDeleteAndListProjects() throws {
        let store = PhotoStore(dataDirectory: dataDir)
        XCTAssertNil(store.initializationError)
        XCTAssertEqual(try store.listProjects().count, 0)

        let changed = expectation(forNotification: PhotoStore.projectsDidChange, object: store)
        changed.expectedFulfillmentCount = 3
        let a = try store.createProject(name: "Election Night")
        let b = try store.createProject(name: "Harbour Fire")
        XCTAssertEqual(Set(try store.listProjects().map(\.name)), ["Election Night", "Harbour Fire"])

        let renamed = try store.renameProject(id: a.id, to: "Election Night – Count")
        XCTAssertEqual(renamed.name, "Election Night – Count")
        wait(for: [changed], timeout: 2)

        try store.deleteProject(id: b.id)
        let remaining = try store.listProjects()
        XCTAssertEqual(remaining.map(\.id), [a.id])
        XCTAssertEqual(remaining.first?.photoCount, 0)
        XCTAssertEqual(remaining.first?.selectCount, 0)
    }

    func testProjectsPersistAcrossRelaunch() throws {
        var projectId = ""
        do {
            let store = PhotoStore(dataDirectory: dataDir)
            projectId = try store.createProject(name: "Persisted Shoot").id
            try store.renameProject(id: projectId, to: "Persisted Shoot (edited)")
            store.flushPersistence()
        }
        // A fresh store over the same data directory simulates an app relaunch.
        let relaunched = PhotoStore(dataDirectory: dataDir)
        let projects = try relaunched.listProjects()
        XCTAssertEqual(projects.map(\.id), [projectId])
        XCTAssertEqual(projects.first?.name, "Persisted Shoot (edited)")
        XCTAssertEqual(try relaunched.openProject(id: projectId).id, projectId)
    }

    func testOpenProjectMakesItActive() throws {
        let store = PhotoStore(dataDirectory: dataDir)
        let project = try store.createProject(name: "Active")
        _ = try store.openProject(id: project.id)
        XCTAssertEqual(store.activeProject()?.id, project.id)
    }

    func testSharePackageRoundTripsIntoWorkspace() async throws {
        let store = PhotoStore(dataDirectory: dataDir)
        let project = try store.createProject(name: "Share / Me")
        let packageURL = try await store.exportProjectPackage(id: project.id, name: project.name)
        defer { try? FileManager.default.removeItem(at: packageURL.deletingLastPathComponent()) }
        XCTAssertTrue(FileManager.default.fileExists(atPath: packageURL.path))
        XCTAssertTrue(packageURL.lastPathComponent.hasSuffix(".photoproject.zip"))
        XCTAssertFalse(packageURL.lastPathComponent.contains("/"))

        let imported = try await store.importProjectPackage(at: packageURL)
        XCTAssertNotEqual(imported.id, project.id, "Conflicting import creates a copy")
        XCTAssertEqual(try store.listProjects().count, 2)
    }

    func testSanitizedFileName() {
        XCTAssertEqual(PhotoStore.sanitizedFileName("A/B:C"), "A-B-C")
        XCTAssertEqual(PhotoStore.sanitizedFileName("   "), "Project")
    }
}
