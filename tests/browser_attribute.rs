use laravel::Application;
use laravel::testing::InteractsWithBrowser;

use crate::support::browser::html;

fn application() -> Application {
    html("<p>Hello</p>")
}

#[laravel::test(app = crate::browser_attribute::application)]
#[should_panic(expected = "the browser step `assert_see(\"Hello\")` never ran: await the page")]
async fn a_page_dropped_with_steps_that_never_ran_fails_the_test(app: Application) {
    let page = app.visit("/").await;

    let _ = page.assert_see("Hello");
}

#[laravel::test(app = crate::browser_attribute::application)]
#[should_panic(expected = "the browser step `visit(\"/\")` never ran: await the page")]
async fn a_visit_dropped_before_it_ran_fails_the_test(app: Application) {
    let _ = app.visit("/");
}

#[laravel::test(app = crate::browser_attribute::application)]
#[should_panic(expected = "the browser step `visit(\"/\")` never ran: await the page")]
async fn steps_chained_on_a_visit_that_never_ran_fail_the_test(app: Application) {
    let _ = app.visit("/").assert_see("Hello");
}

#[laravel::test(app = crate::browser_attribute::application)]
async fn steps_chained_on_a_visit_run_with_one_await(app: Application) {
    app.visit("/").assert_see("Hello").assert_path_is("/").await;
}

#[laravel::test(app = crate::browser_attribute::application)]
async fn a_test_whose_steps_all_ran_passes(app: Application) -> laravel::Result<()> {
    let page = app.visit("/").await;
    page.assert_see("Hello").await;
    assert_eq!(page.text(":is(p)").await, "Hello");

    Ok(())
}

#[laravel::test(app = crate::browser_attribute::application)]
async fn steps_chained_on_a_visit_return_a_page_to_use_again(app: Application) {
    let page = app.visit("/").assert_see("Hello").await;

    page.assert_path_is("/").await;
    assert_eq!(page.text(":is(p)").await, "Hello");
}
