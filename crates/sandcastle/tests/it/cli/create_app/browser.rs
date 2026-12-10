//! The person's browser: it follows redirects, submits a page's form, and
//! keeps the fake GitHub's cookie by the rules of `SameSite` and `Secure`.
//! The fake GitHub is a public https site to it, as the Google Cloud stand's
//! is, and the command's page another site.

use reqwest::{Method, Url, header};

use super::http;

/// What the browser shows.
#[derive(Debug)]
pub(super) struct Page {
    pub(super) url: Url,
    pub(super) status: u16,
    pub(super) body: String,
}

/// The value of the attribute `name` of `tag`, unescaped.
fn attribute(tag: &str, name: &str) -> Option<String> {
    let (_, value) = tag.split_once(&format!(" {name}=\""))?;
    let value = value.split_once('"')?.0;
    let chars = [
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&quot;", "\""),
        ("&#39;", "'"),
    ];
    let text = (chars.iter()).fold(value.to_owned(), |text, (from, to)| text.replace(from, to));
    Some(text.replace("&amp;", "&"))
}

impl Page {
    /// The tags `name` of the page.
    fn tags(&self, name: &str) -> Vec<&str> {
        let open = format!("<{name}");
        let rest = self.body.split(&open).skip(1);
        rest.map(|rest| rest.split('>').next().unwrap()).collect()
    }

    /// Where the page's form goes.
    pub(super) fn action(&self) -> Url {
        let form = self.tags("form")[0];
        self.url.join(&attribute(form, "action").unwrap()).unwrap()
    }

    /// The page's fields, by name.
    pub(super) fn fields(&self) -> Vec<(String, String)> {
        let field = |tag| Some((attribute(tag, "name")?, attribute(tag, "value")?));
        self.tags("input").into_iter().filter_map(field).collect()
    }

    pub(super) fn field(&self, name: &str) -> String {
        let mut fields = self.fields().into_iter();
        fields.find(|(n, _)| n == name).expect(name).1
    }
}

/// A cookie as the browser keeps it.
#[derive(Clone)]
pub(super) struct Cookie {
    pub(super) pair: String,
    /// In lower case.
    pub(super) attributes: Vec<String>,
}

impl Cookie {
    fn of(set: &str) -> Self {
        let mut parts = set.split(';').map(str::trim);
        Self {
            pair: parts.next().unwrap().to_owned(),
            attributes: parts.map(str::to_ascii_lowercase).collect(),
        }
    }

    fn has(&self, attribute: &str) -> bool {
        self.attributes.iter().any(|a| a == attribute)
    }

    /// Whether a page of another site sends it with a navigation by
    /// `method`: `SameSite=None` with any, if `Secure` too; `Lax`, as one
    /// that names no `SameSite`, with a GET alone; `Strict` with none.
    fn crosses(&self, method: &Method) -> bool {
        if self.has("samesite=none") {
            self.has("secure")
        } else {
            !self.has("samesite=strict") && method == Method::GET
        }
    }
}

/// The browser.
#[derive(Clone)]
pub(super) struct Web {
    /// The site of the fake GitHub.
    github: String,
    pub(super) cookie: Option<Cookie>,
}

impl Web {
    pub(super) fn new(github: &str) -> Self {
        Self {
            github: Url::parse(github).unwrap().origin().ascii_serialization(),
            cookie: None,
        }
    }

    /// Opens an address the person typed.
    pub(super) async fn open(&mut self, url: &str) -> Page {
        let url = Url::parse(url).unwrap();
        self.go(Method::GET, url, None, None).await
    }

    /// Submits the form of `page` with `changed` in its fields.
    pub(super) async fn submit(&mut self, page: &Page, changed: &[(&str, &str)]) -> Page {
        let mut fields = page.fields();
        for (name, value) in changed {
            let field = fields.iter_mut().find(|(n, _)| n == name).expect(name);
            (*value).clone_into(&mut field.1);
        }
        let from = page.url.origin().ascii_serialization();
        let body = Some(fields);
        self.go(Method::POST, page.action(), body, Some(from)).await
    }

    /// The page at the end of `url`'s redirects, the navigation started by a
    /// page of the site `from` (the person's own with none).
    async fn go(
        &mut self,
        mut method: Method,
        mut url: Url,
        mut form: Option<Vec<(String, String)>>,
        from: Option<String>,
    ) -> Page {
        loop {
            let site = url.origin().ascii_serialization();
            let own = from.as_ref().is_none_or(|from| *from == site);
            let mut request = http().request(method.clone(), url.clone());
            if let Some(form) = &form {
                request = request.form(form);
            }
            if let Some(cookie) = self.cookie.as_ref().filter(|_| site == self.github)
                && (own || cookie.crosses(&method))
            {
                request = request.header(header::COOKIE, &cookie.pair);
            }
            let answer = request.send().await.unwrap();
            if let Some(set) = answer.headers().get(header::SET_COOKIE) {
                self.cookie = Some(Cookie::of(set.to_str().unwrap()));
            }
            let Some(location) = answer.headers().get(header::LOCATION) else {
                return Page {
                    url,
                    status: answer.status().as_u16(),
                    body: answer.text().await.unwrap(),
                };
            };
            url = url.join(location.to_str().unwrap()).unwrap();
            (method, form) = (Method::GET, None);
        }
    }
}
