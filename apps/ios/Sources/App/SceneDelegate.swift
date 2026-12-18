import UIKit

final class SceneDelegate: UIResponder, UIWindowSceneDelegate {
    var window: UIWindow?

    func scene(
        _ scene: UIScene,
        willConnectTo session: UISceneSession,
        options connectionOptions: UIScene.ConnectionOptions
    ) {
        guard let windowScene = scene as? UIWindowScene else { return }

        let window = UIWindow(windowScene: windowScene)
        window.overrideUserInterfaceStyle = .dark
        window.tintColor = AppTheme.accentPrimary

        let navigationController = UINavigationController(rootViewController: ProjectsViewController(store: .shared))
        navigationController.navigationBar.prefersLargeTitles = true
        window.rootViewController = navigationController
        window.makeKeyAndVisible()
        self.window = window
    }

    func sceneDidEnterBackground(_ scene: UIScene) {
        // Persist catalog/project state promptly; the app may be suspended or terminated.
        PhotoStore.shared.flushPersistence()
        PhotoStore.shared.bookmarks.waitForPendingWrites()
    }
}
