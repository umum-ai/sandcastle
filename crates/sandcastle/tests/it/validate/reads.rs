//! Reads stay inside the checkout: a directory or a file linked outside it
//! is refused, and nothing outside is read.

use super::*;

/// A stack's directory outside the checkout, and test files linked to
/// outside it, are refused; nothing outside is read (what is there would
/// be a problem of its own when read).
#[tokio::test]
async fn reads_stay_inside_the_checkout() {
    let dir = tempfile::tempdir().unwrap();
    let outside = dir.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("main.tf"), "module {").unwrap();
    std::fs::write(outside.join("a.tftest.hcl"), "run {").unwrap();
    let repo = dir.path().join("repo");
    for (path, text) in files(INFRA, "main", &[]) {
        let file = repo.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }
    let fake = Fake::load();
    let web = fake.tree(WEB, "main");

    let config = config_file(dir.path(), |y| {
        replaced(&y, "path: stack}", "path: ../outside}")
    });
    let checked = validate(&config, &[(INFRA, &repo), (WEB, &web)]).await;
    let expected = format!(
        "{}: the stack's directory ../outside leaves the repository",
        config.display()
    );
    assert_eq!(checked.problem(), expected);

    // absolute, though `stack` is a directory of the checkout
    let config = config_file(dir.path(), |y| {
        replaced(&y, "path: stack}", "path: /stack}")
    });
    let checked = validate(&config, &[(INFRA, &repo), (WEB, &web)]).await;
    let expected = format!(
        "{}: the stack's directory /stack is absolute; it is a directory of the repository",
        config.display()
    );
    assert_eq!(checked.problem(), expected);

    // `link/..` is the parent of the link's target, outside: the stack's
    // directory and a service's module path through it are refused
    std::os::unix::fs::symlink(&outside, repo.join("link")).unwrap();
    let web_copy = checkout(&files(WEB, "main", &[]));
    std::os::unix::fs::symlink(&outside, web_copy.path().join("link")).unwrap();
    let config = config_file(dir.path(), |y| {
        let y = replaced(&y, "path: stack}", "path: link/../stack}");
        replaced(&y, "module: deploy}", "module: link/../deploy}")
    });
    let checked = validate(&config, &[(INFRA, &repo), (WEB, web_copy.path())]).await;
    let file = config.display();
    assert_eq!(
        checked.problems(),
        [
            format!(
                "{file}: the stack's directory link/../stack is not a directory of the repository"
            ),
            format!(
                "{file}: the service web (demo/web): the module path \"link/../deploy\" names no directory of the repository"
            ),
        ]
    );
    std::fs::remove_file(repo.join("link")).unwrap();

    let config = config_file(dir.path(), |y| y);
    std::os::unix::fs::symlink(&outside, repo.join("stack/tests")).unwrap();
    let checked = validate(&config, &[(INFRA, &repo), (WEB, &web)]).await;
    let expected = "the stack holds stack/tests, which is not a regular file";
    assert_eq!(checked.problem(), expected);
}
