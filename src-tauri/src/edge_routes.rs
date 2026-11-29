//! `/api/**` → scope 路由表（由官网 __cloudfrontCompat.encryptedAPIRoutes 生成）。
//! 只用于决定加密请求发往哪个端点：user/playback/public/dynamic。

pub static ROUTES: &[(&str, &str, &str)] = &[
    ("POST", "/api/account/loginByPassword", "user"),
    ("POST", "/api/account/logout", "user"),
    ("GET", "/api/account/me", "user"),
    ("POST", "/api/account/password", "user"),
    ("PATCH", "/api/account/profile", "user"),
    ("POST", "/api/account/registerByPassword", "user"),
    ("POST", "/api/ai-wish", "user"),
    ("DELETE", "/api/posts/:id/collect", "user"),
    ("POST", "/api/posts/:id/collect", "user"),
    ("POST", "/api/posts/:id/comments", "user"),
    ("POST", "/api/posts/:id/comments/:cid/guest-like", "user"),
    ("DELETE", "/api/posts/:id/comments/:cid/like", "user"),
    ("POST", "/api/posts/:id/comments/:cid/like", "user"),
    ("GET", "/api/posts/:id/comments/liked", "user"),
    ("POST", "/api/posts/:id/guest-comments", "user"),
    ("POST", "/api/posts/:id/guest-like", "user"),
    ("GET", "/api/posts/:id/guest-liked", "user"),
    ("DELETE", "/api/posts/:id/like", "user"),
    ("POST", "/api/posts/:id/like", "user"),
    ("POST", "/api/posts/:id/visit", "user"),
    ("DELETE", "/api/users/:id/follow", "user"),
    ("POST", "/api/users/:id/follow", "user"),
    ("GET", "/api/users/me/collects", "user"),
    ("POST", "/api/users/me/collects/delete", "user"),
    ("GET", "/api/users/me/comments", "user"),
    ("GET", "/api/users/me/follows", "user"),
    ("GET", "/api/users/me/history", "user"),
    ("POST", "/api/users/me/history", "user"),
    ("POST", "/api/users/me/history/delete", "user"),
    ("POST", "/api/users/me/history/sync", "user"),
    ("GET", "/api/users/me/likes", "user"),
    ("POST", "/api/users/me/likes/delete", "user"),
    ("POST", "/api/users/me/likes/sync", "user"),
    ("GET", "/api/users/me/messages", "user"),
    ("DELETE", "/api/users/me/messages/:id", "user"),
    ("POST", "/api/users/me/messages/:id/read", "user"),
    ("POST", "/api/users/me/messages/batch-delete", "user"),
    ("POST", "/api/users/me/messages/read-all", "user"),
    ("GET", "/api/users/me/messages/unread-count", "user"),
    ("DELETE", "/api/videos/:id/collect", "user"),
    ("POST", "/api/videos/:id/collect", "user"),
    ("POST", "/api/videos/:id/comments", "user"),
    ("POST", "/api/videos/:id/comments/:cid/guest-like", "user"),
    ("DELETE", "/api/videos/:id/comments/:cid/like", "user"),
    ("POST", "/api/videos/:id/comments/:cid/like", "user"),
    ("GET", "/api/videos/:id/comments/liked", "user"),
    ("GET", "/api/videos/:id/comments/state", "user"),
    ("POST", "/api/videos/:id/feedback", "user"),
    ("POST", "/api/videos/:id/guest-comments", "user"),
    ("POST", "/api/videos/:id/guest-like", "user"),
    ("GET", "/api/videos/:id/guest-liked", "user"),
    ("GET", "/api/videos/:id/interaction-state", "user"),
    ("DELETE", "/api/videos/:id/like", "user"),
    ("POST", "/api/videos/:id/like", "user"),
    ("GET", "/api/videos/:id/rating", "user"),
    ("POST", "/api/videos/:id/rating", "user"),
    ("POST", "/api/videos/:id/report", "user"),
    ("GET", "/api/videos/following", "user"),
    ("POST", "/api/media/playback/previews", "playback"),
    ("POST", "/api/media/prerolls/:id/playback", "playback"),
    ("POST", "/api/posts/:id/playback", "playback"),
    ("POST", "/api/videos/:id/episodes/:ep/playback", "playback"),
    ("GET", "/api/videos/:id/play", "playback"),
    ("POST", "/api/videos/:id/playback", "playback"),
    ("GET", "/api/feed/post/today", "public"),
    ("GET", "/api/feed/recommend", "public"),
    ("GET", "/api/feed/today", "public"),
    ("GET", "/api/home/latest", "public"),
    ("GET", "/api/home/recommends", "public"),
    ("GET", "/api/posts", "public"),
    ("GET", "/api/posts/:id/adjacent", "public"),
    ("GET", "/api/posts/:id/related", "public"),
    ("GET", "/api/posts/category/:route", "public"),
    ("GET", "/api/posts/tag/:tag", "public"),
    ("GET", "/api/posts/user/:id", "public"),
    ("GET", "/api/ranks/:type", "public"),
    ("GET", "/api/search/hot", "public"),
    ("GET", "/api/search/suggest", "public"),
    ("GET", "/api/search/tags/hot", "public"),
    ("GET", "/api/site/categories/post", "public"),
    ("GET", "/api/site/categories/video", "public"),
    ("GET", "/api/site/config", "public"),
    ("GET", "/api/site/links", "public"),
    ("GET", "/api/site/menus", "public"),
    ("GET", "/api/site/meta", "public"),
    ("GET", "/api/site/pages", "public"),
    ("GET", "/api/site/pages/:slug", "public"),
    ("GET", "/api/site/sorts/video", "public"),
    ("GET", "/api/site/transit", "public"),
    ("GET", "/api/site/watermark", "public"),
    ("GET", "/api/tags", "public"),
    ("GET", "/api/topics", "public"),
    ("GET", "/api/topics/:slug", "public"),
    ("GET", "/api/users/:id/stats", "public"),
    ("GET", "/api/videos", "public"),
    ("GET", "/api/videos/:id/related", "public"),
    ("GET", "/api/videos/category/:route", "public"),
    ("GET", "/api/videos/long", "public"),
    ("GET", "/api/videos/report-reasons", "public"),
    ("GET", "/api/videos/sort/:route", "public"),
    ("GET", "/api/videos/tag/:tag", "public"),
    ("GET", "/api/videos/user/:id", "public"),
    ("POST", "/api/edge/image", "dynamic"),
    ("GET", "/api/home", "dynamic"),
    ("POST", "/api/media/covers", "dynamic"),
    ("GET", "/api/posts/:id", "dynamic"),
    ("GET", "/api/posts/:id/comments", "dynamic"),
    ("POST", "/api/posts/:id/share", "dynamic"),
    ("GET", "/api/search", "dynamic"),
    ("GET", "/api/site/address-poster", "dynamic"),
    ("POST", "/api/site/click", "dynamic"),
    ("GET", "/api/site/entries", "dynamic"),
    ("GET", "/api/site/go-home", "dynamic"),
    ("POST", "/api/site/home-slots", "dynamic"),
    ("POST", "/api/stats/click", "dynamic"),
    ("POST", "/api/stats/origin", "dynamic"),
    ("GET", "/api/users/:id", "dynamic"),
    ("GET", "/api/videos/:id", "dynamic"),
    ("GET", "/api/videos/:id/comments", "dynamic"),
    ("GET", "/api/videos/:id/comments/:cid/replies", "dynamic"),
    ("GET", "/api/videos/:id/next", "dynamic"),
    ("POST", "/api/videos/:id/play", "dynamic"),
    ("POST", "/api/videos/:id/episode-stats", "dynamic"),
    ("POST", "/api/videos/:id/visit", "dynamic"),
    ("POST", "/api/videos/recommend", "dynamic"),
    ("POST", "/api/videos/recommend/ref/:ref", "dynamic"),
    ("GET", "/api/whoami", "dynamic"),
];

/// 把业务请求解析到加密端点 scope；语义对齐官网 `requestScope`。
pub fn scope_for(method: &str, path: &str) -> &'static str {
    let method = if method.eq_ignore_ascii_case("HEAD") {
        "GET"
    } else {
        method
    };
    let (pathname, query) = match path.split_once('?') {
        Some((p, q)) => (p, q),
        None => (path, ""),
    };
    let segments: Vec<&str> = pathname.split('/').collect();

    let mut best: Option<(&'static str, usize)> = None;
    for (m, pattern, scope) in ROUTES {
        if !m.eq_ignore_ascii_case(method) {
            continue;
        }
        let pattern_segments: Vec<&str> = pattern.split('/').collect();
        if pattern_segments.len() != segments.len() {
            continue;
        }
        let dynamic = pattern_segments.iter().filter(|s| s.starts_with(':')).count();
        if !match_segments(&pattern_segments, &segments) {
            continue;
        }
        if best.map_or(true, |(_, d)| dynamic < d) {
            best = Some((scope, dynamic));
        }
    }

    let scope = match best {
        Some((scope, _)) => scope,
        None => {
            // 未知路由：GET 走 dynamic，其余走 user（仅作兜底，正常路径都在表里）。
            return if method.eq_ignore_ascii_case("GET") { "dynamic" } else { "user" };
        }
    };
    // public 通道下 sort=random/rand 需要走 dynamic（随机内容不可缓存）。
    if scope == "public" && has_random_sort(query) {
        return "dynamic";
    }
    scope
}

fn match_segments(pattern: &[&str], actual: &[&str]) -> bool {
    pattern.iter().zip(actual).all(|(p, a)| {
        if let Some(name) = p.strip_prefix(':') {
            if matches!(name, "id" | "cid" | "ep") {
                !a.is_empty() && a.bytes().all(|b| b.is_ascii_digit())
            } else {
                !a.is_empty()
            }
        } else {
            p == a
        }
    })
}

fn has_random_sort(query: &str) -> bool {
    query.split('&').any(|pair| {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        if k != "sort" {
            return false;
        }
        let lower = v.trim().to_ascii_lowercase();
        lower == "random" || lower == "rand"
    })
}

#[cfg(test)]
mod tests {
    use super::scope_for;

    #[test]
    fn resolves_known_paths() {
        assert_eq!(scope_for("GET", "/api/videos?page=1"), "public");
        assert_eq!(scope_for("GET", "/api/videos/category/1"), "public");
        assert_eq!(scope_for("GET", "/api/search?q=x"), "dynamic");
        assert_eq!(scope_for("GET", "/api/posts/123"), "dynamic");
        assert_eq!(scope_for("GET", "/api/posts/123/comments"), "dynamic");
        assert_eq!(scope_for("GET", "/api/videos/123/play?ep=1"), "playback");
        assert_eq!(scope_for("POST", "/api/videos/1/episodes/2/playback"), "playback");
        assert_eq!(scope_for("POST", "/api/account/loginByPassword"), "user");
        assert_eq!(scope_for("DELETE", "/api/videos/1/like"), "user");
        assert_eq!(scope_for("POST", "/api/videos/1/comments"), "user");
    }

    #[test]
    fn public_random_sort_goes_dynamic() {
        assert_eq!(scope_for("GET", "/api/posts?page=1&sort=random"), "dynamic");
        assert_eq!(scope_for("GET", "/api/posts?sort=rand"), "dynamic");
        assert_eq!(scope_for("GET", "/api/posts?page=1&sort=new"), "public");
    }
}
