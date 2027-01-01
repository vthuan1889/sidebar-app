use serde_json::{Value, json};
use tern_bot::engine::LocalEngine;
use tern_bot::groups::extract_mentions;
use tern_bot::paths::Paths;
use tern_bot_proto::{BotGroupMemberSummary, CreateBotInput, RpcRequest};

fn member(slug: &str, name: &str) -> BotGroupMemberSummary {
    BotGroupMemberSummary {
        group_id: "g".into(),
        host_name: "h".into(),
        bot_slug: slug.into(),
        bot_name: name.into(),
        is_remote: false,
        joined_after_seq: 0,
    }
}

fn mentioned(text: &str, author_kind: &str, author_ref: &str) -> Vec<String> {
    let members = [member("alice", "Alice"), member("bob", "Bob")];
    extract_mentions(text, &members, author_kind, author_ref)
        .into_iter()
        .map(|m| m.bot_slug)
        .collect()
}

fn owner_mentions(text: &str) -> Vec<String> {
    mentioned(text, "owner", "owner")
}

fn slugs_in(text: &str, members: &[BotGroupMemberSummary], author_kind: &str, author_ref: &str) -> Vec<String> {
    extract_mentions(text, members, author_kind, author_ref)
        .into_iter()
        .map(|m| m.bot_slug)
        .collect()
}

#[test]
fn a_mention_glued_to_cjk_text_or_full_width_punctuation_still_resolves() {
    for text in [
        "@alice看一下",
        "@alice，",
        "@alice님",
        "@aliceさん、",
        "@alice。",
        "ping @alice에게 please",
    ] {
        assert_eq!(owner_mentions(text), ["alice"], "{text:?}");
    }
    assert_eq!(owner_mentions("@alice，@bob"), ["alice", "bob"]);
    assert_eq!(owner_mentions("@alice：@bob"), ["alice", "bob"]);
    assert_eq!(owner_mentions("@everyone에게"), ["alice", "bob"]);
    assert_eq!(owner_mentions("@all님"), ["alice", "bob"]);
    assert!(owner_mentions("`@alice看一下`").is_empty());
}

#[test]
fn a_longer_member_name_wins_over_a_prefix_or_broadcast() {
    let members = [
        member("sage", "Sage"),
        member("sage-bot", "Sage봇"),
        member("everyone-bot", "Everyone봇"),
        member("helper", "小助手"),
        member("reviewer", "리뷰어"),
    ];
    let slugs = |text: &str| slugs_in(text, &members, "owner", "owner");
    assert_eq!(slugs("@Sage봇에게"), ["sage-bot"]);
    assert_eq!(slugs("@Sage에게"), ["sage"]);
    assert!(slugs("@Sage봇x").is_empty());
    assert!(slugs("@everyone봇x").is_empty());
    assert_eq!(slugs("@everyone에게"), ["sage", "sage-bot", "everyone-bot", "helper", "reviewer"]);
    assert_eq!(slugs("@小助手你好"), ["helper"]);
    assert_eq!(slugs("@리뷰어님"), ["reviewer"]);
    assert!(slugs_in("@Sage에게", &members[..1], "bot", "h/sage").is_empty());
}

#[test]
fn masked_spans_never_resolve_but_a_real_mention_beside_them_does() {
    for text in [
        "```\n@alice rm -rf\n```\n@bob please check",
        "~~~\n@alice rm -rf\n~~~ @bob please check",
        "run `echo @alice now` then @bob",
        "he said \"ping @alice now\" to @bob",
        "he said \u{201c}ping @alice\nnow\u{201d} to @bob",
        "> @alice said so\n@bob thoughts?",
        "  > @alice said so\n@bob thoughts?",
    ] {
        assert_eq!(owner_mentions(text), ["bob"], "{text:?}");
    }
}

#[test]
fn masked_spans_alone_address_no_one() {
    for text in [
        "```\n@alice and @bob",
        "`@alice` \"@bob\"",
        "```\n@all\n```",
        "`@everyone`",
    ] {
        assert!(owner_mentions(text).is_empty(), "{text:?}");
    }
}

#[test]
fn file_references_beside_quoted_prose_keep_the_member_between_them() {
    for text in [
        "Check `@/src/app.ts` and ask @Alice to run `pnpm test`",
        "Look at \"@/etc/hosts\" and ask @Alice to check \"status\"",
        "Look at \u{201c}@~/notes.md\u{201d} and ask @Alice to check \u{201c}status\u{201d}",
        "Open @/a.ts` and ask @Alice to run `pnpm test`",
        "Open @C:\\a.ts` and ask @Alice to run `pnpm test`",
    ] {
        assert_eq!(owner_mentions(text), ["alice"], "{text:?}");
    }
}

#[test]
fn a_quoted_file_reference_never_addresses_the_member_in_its_path() {
    for text in [
        "@\"/Users/me/@Alice notes/a.png\" `x` \"y\"",
        "@'/Users/me/@Alice notes/a.png' more",
        // A stray quote earlier must not pair with the reference's opening quote.
        "the 5\" screen @\"/a @Alice b\" more",
    ] {
        assert!(owner_mentions(text).is_empty(), "{text:?}");
    }
}

#[test]
fn a_member_after_a_stray_quote_and_before_a_quoted_path_is_still_addressed() {
    for lead in [
        "The 27\" monitor flickers. @Alice can you check",
        "Use 2\" margins. @Alice compare @\"/a b.pdf\" and",
    ] {
        let text = format!("{lead} @\"/Users/me/Desktop/Screen Shot 1.png\"");
        assert_eq!(owner_mentions(&text), ["alice"], "{text:?}");
    }
}

#[test]
fn a_mention_glued_into_a_web_link_is_ignored() {
    assert!(owner_mentions("https://x.org/@alice").is_empty());
    assert!(owner_mentions("www.example.org?to=@everyone").is_empty());
    assert!(owner_mentions("example.org#@everyone").is_empty());
    assert_eq!(owner_mentions("[profile](https://example.org/@alice) and @alice"), ["alice"]);
    assert_eq!(owner_mentions("@alice see example.org/@bob"), ["alice"]);
    assert_eq!(owner_mentions("@alice/@bob please check"), ["bob"]);
    assert_eq!(owner_mentions("@alice#@bob"), ["bob"]);
    assert_eq!(owner_mentions("@whoever/@bob"), ["bob"]);
}

#[test]
fn a_bot_reply_hands_off_to_the_member_named_after_a_quoted_path() {
    let reply = "Look at \"@/etc/hosts\" and ask @Alice to check \"status\"";
    assert_eq!(mentioned(reply, "bot", "h/bob"), ["alice"]);
    assert!(mentioned("see ```\n@alice\n``` done", "bot", "h/bob").is_empty());
}

#[test]
fn tilde_fences_only_hide_mentions_from_a_line_or_list_start() {
    for text in ["thanks~~~ @alice can you check?", "~~~ nice ~~~ @alice"] {
        assert_eq!(owner_mentions(text), ["alice"], "{text:?}");
    }
    assert_eq!(owner_mentions("note~~~\n~~~\nfoo ~~~ bar\n@alice\n~~~\n@bob"), ["bob"]);
    assert_eq!(owner_mentions("note~~~\n~~~~~\n~~~\n@alice\n~~~~~\n@bob"), ["bob"]);
    assert_eq!(owner_mentions("~~~\n@alice\n~~~\n@bob"), ["bob"]);
    assert_eq!(owner_mentions("  ~~~ts\n@alice\n  ~~~\n@bob"), ["bob"]);
    assert_eq!(owner_mentions("1. - ~~~\n@alice\n~~~\n@bob"), ["bob"]);
    assert!(owner_mentions("~~~\n@alice").is_empty());
}

#[test]
fn double_backtick_code_spans_hide_mentions() {
    assert_eq!(owner_mentions("Heads up ``@everyone`` x, @bob y"), ["bob"]);
    assert_eq!(owner_mentions("Ask @bob about ``run `git status` with @alice please``"), ["bob"]);
    assert_eq!(owner_mentions("`x ``y` @alice `` @bob"), ["alice", "bob"]);
    assert_eq!(owner_mentions("@\"/a ``b/x.txt\" @alice see ``y``"), ["alice"]);
}

#[test]
fn indented_code_blocks_hide_mentions_except_the_first_words() {
    assert_eq!(owner_mentions("Example:\n\n    @everyone here\n    @alice too\n\n@bob check"), ["bob"]);
    assert_eq!(owner_mentions("Example:\r\n\r\n\t@everyone\r\n@bob check"), ["bob"]);
    assert_eq!(owner_mentions("# Title\n    @everyone\n@bob check"), ["bob"]);
    assert_eq!(owner_mentions("```\nx\n```\n    @everyone\n@bob check"), ["bob"]);
    assert_eq!(owner_mentions("Intro\n    @bob check"), ["bob"]);
    assert_eq!(owner_mentions("- Review\n\n    @bob check"), ["bob"]);
    assert_eq!(
        owner_mentions("See:\n    ```js\n    a\n\n    @alice\n    ```\n@bob check"),
        ["bob"]
    );
    assert_eq!(owner_mentions("    @everyone\n\n@bob check"), ["alice", "bob"]);
    assert_eq!(owner_mentions("    @alice\n    @bob"), ["alice", "bob"]);
    assert_eq!(
        owner_mentions("> Replying to the earlier message from Alice:\n> hi\n\n    @bob look"),
        ["bob"]
    );
    assert_eq!(
        owner_mentions(
            "> Replying to my earlier message:\n> hi\n\nSee:\n\n    @everyone\n\n@bob check"
        ),
        ["bob"]
    );
}

#[test]
fn longer_backtick_fences_close_only_at_a_run_as_long() {
    for text in [
        "````\nrun this:\n```\n@everyone hi\n````\n@alice over to you",
        "````\n```\n@everyone\n`````\n@alice over to you",
        "```\n@everyone\n``` @alice over to you",
    ] {
        assert_eq!(owner_mentions(text), ["alice"], "{text:?}");
    }
    for text in [
        "Use ```` to wrap a block that has ``` inside, @bob",
        "Use ```` to wrap a block that has ``` inside, @bob:\n````md\n```\n@everyone\n```\n````",
        "- ```` wraps a block that has ``` inside, @bob:\n````md\n@everyone\n````",
    ] {
        assert_eq!(owner_mentions(text), ["bob"], "{text:?}");
    }
}

#[test]
fn escaped_json_strings_and_web_link_boundaries_hide_false_mentions() {
    assert_eq!(
        owner_mentions(r#"@Bob check {"message":"Say \"@everyone hello\" now"}"#),
        ["bob"]
    );
    assert_eq!(
        owner_mentions(r#"{"message":"Say \"@Alice hello\""} @Alice check"#),
        ["alice"]
    );
    assert_eq!(
        owner_mentions(r#"He said "C:\dir\" @Alice please "now""#),
        ["alice"]
    );
    assert!(owner_mentions("https://x.org/@alice").is_empty());
    assert!(owner_mentions("https://x.org/search?q=ping+@alice").is_empty());
    assert!(owner_mentions("https://x.org/?reviewers=@bob,@everyone").is_empty());
    assert_eq!(owner_mentions("https://x.org/?q=+@everyone then @alice"), ["alice"]);
    assert_eq!(owner_mentions("[docs](https://x.org),@alice review"), ["alice"]);
    assert_eq!(owner_mentions("<https://x.org>,@alice review"), ["alice"]);
    assert_eq!(owner_mentions("https://x.org/a(详情，请@alice检查)"), ["alice"]);
    assert!(owner_mentions("www.example.org?to=@everyone").is_empty());
    assert!(owner_mentions("example.org#@everyone").is_empty());
    assert_eq!(owner_mentions("[profile](https://example.org/@alice) and @alice"), ["alice"]);
    assert_eq!(owner_mentions("@alice see example.org/@everyone"), ["alice"]);
    assert!(owner_mentions("https://x.org/?q=\"a\"&to=@alice").is_empty());
    assert_eq!(
        owner_mentions("Review https://x.org/?to=@everyone, owner=@alice please"),
        ["alice"]
    );
    assert!(owner_mentions("@[Alice](https://example.org) added a label").is_empty());
    assert!(owner_mentions("@[Alice](https://example.org \"Profile\") added a label").is_empty());
    assert!(owner_mentions("@[Alice](http://example.org 'Profile') added a label").is_empty());
    assert_eq!(
        owner_mentions("@[Bob](https://example.org/a(b) (Profile)) ask @Alice"),
        ["alice"]
    );
    assert_eq!(owner_mentions("@[Bob](https://example.org/a(b)) ask @Alice"), ["alice"]);
    for text in [
        "@[Alice](https://example.org\n\"Profile\") added a label",
        "@[Alice](https://example.org\r\n\"Profile\") added a label",
        "@[Alice](https://example.org\n\n) added a label",
        "@[Alice](https://example.org\r\n \r\n) added a label",
        "@[Alice](<https://example.org>\n\n\"Profile\") added a label",
        "@[Alice](https://example.org \"Pro\n\nfile\") added a label",
    ] {
        assert!(owner_mentions(text).is_empty(), "{text:?}");
    }
}

#[test]
fn quoted_single_curly_and_paired_quotes_mask_mentions_but_apostrophes_do_not() {
    for text in [
        "Don't copy '@Alice please review' when you're asking @Bob instead",
        "This ‘ is unmatched; ask @Bob if it’s ready",
        "‘Tis ready\n\n@Bob, check the users’ list",
        "Ersetze »Hallo« @Bob durch »Tschüss«",
        "Зроби п'ять тестів, @Bob, і перевір об'єкт",
        "Fix `parse()`'s output, @Bob, so '--json' works",
        "**Alice**'s patch, @Bob, breaks the tests' output",
    ] {
        assert_eq!(owner_mentions(text), ["bob"], "{text:?}");
    }
    for text in [
        "Rewrite '@everyone please review' for me",
        "Translate 's’il vous plaît @everyone, vérifiez' for me",
        "Reformule « @everyone merci de vérifier »",
        "Übersetze „@everyone bitte prüfen“",
        "请翻译「@Bob 看一下」",
        "引用『@everyone 明天开会』",
        "帮我润色‘@Bob 先别提交’",
        "Rewrite ‘@Bob it’s fine’ for me",
    ] {
        assert!(owner_mentions(text).is_empty(), "{text:?}");
    }
}

#[test]
fn markdown_link_targets_images_and_definitions_hide_mentions_but_link_text_does_not() {
    let members = [
        member("alice", "Alice"),
        member("bob", "Bob"),
        member("eve", "Eve"),
    ];
    assert_eq!(
        slugs_in(
            "[@Eve][@Bob] check [this build](@Bob).\n\n[@Bob]: https://example.org/release",
            &members,
            "owner",
            "owner",
        ),
        ["eve"]
    );
    assert_eq!(
        slugs_in(
            "[@Eve](https://example.org/@Bob) ask @Bob",
            &members,
            "owner",
            "owner",
        ),
        ["eve", "bob"]
    );
    assert_eq!(
        slugs_in(
            "![@Bob](https://example.org/@Alice) @Alice",
            &members,
            "owner",
            "owner",
        ),
        ["alice"]
    );
    assert_eq!(
        slugs_in(
            "[@Bob]: https://example.org/@Alice\n@Alice",
            &members,
            "owner",
            "owner",
        ),
        ["alice"]
    );
}

#[test]
fn mention_endings_emphasis_brackets_and_starred_everyone_follow_boundary_rules() {
    for text in [
        "**@Alice** please check",
        "*@Alice* please check",
        "***@Alice*** please check",
        "__ask @Alice__ please check",
        "**ask @Alice**",
        "**ask @Alice.**",
        "**ask @Alice...**",
        "_**@Alice**_ please check",
        "[@Alice] please check",
        "[@Alice](https://example.com) please check",
        "@Alice's turn",
        "@Alice\u{2019}s turn",
        "Ask @Alice...",
        "Ask @Alice\u{2026}",
        "@Alice\u{2014}please check",
        "@Alice\u{2013}please check",
    ] {
        assert_eq!(owner_mentions(text), ["alice"], "{text:?}");
    }
    assert_eq!(owner_mentions("**@everyone** heads up"), ["alice", "bob"]);
    assert_eq!(owner_mentions("Ping @everyone..."), ["alice", "bob"]);
    assert_eq!(owner_mentions("**@Alice** and **@Bob**"), ["alice", "bob"]);
    for text in [
        "Ask @Alice**x",
        "Ask @everyone**x",
        "Ask @Alice...js",
        "Ask @Alice\u{2026}js",
        "Ask @everyone\u{2026}js",
        "**@Alice**...js",
        "**@Alice**.js",
        "logs/**@everyone**",
        "Ask @Alice.com",
        "Ask @Alice'sfoo",
        "~~@Alice~~ please check",
        "~~**@Alice**~~ please check",
        "~~@everyone~~ please check",
        "I read @everyone's notes",
        "foo[@everyone] = 1",
        "arr[@Alice] = 1",
        "[@Alice]: https://example.com",
        "{@Alice}",
        "Ask @everyone**",
        "**ask @everyone** please",
        "**@everyone**\u{2014}note",
        "Ask @everyone\u{2014}note",
        "[@everyone]",
        "what do you think of @Alice's plan",
    ] {
        assert!(owner_mentions(text).is_empty(), "{text:?}");
    }
}

#[test]
fn backticks_in_code_lines_do_not_close_fences_early() {
    for text in [
        "````\nrun this:\n```\n@everyone hi\n````\n@alice over to you",
        "````\n```\n@everyone\n`````\n@alice over to you",
        "```\n@everyone\n``` @alice over to you",
        "@alice please check this sample\n```js\nconst fence = \"```\";\n// @everyone hi\n```",
        "```js\n// ```\n```\n@alice check",
        "```js\r\n// ```\r\n```\r\n@alice check",
        "```js\nconst x = 1``` @alice go\n```js\n@bob\n```",
        "```js\nconst x = 1```\n@alice go\n```js\n@bob\n```",
        "```js\nconst x = 1```@alice go\n```js\n@bob\n```",
        "````js\nconst x = \"````\";\n@alice go\n```",
        "```js\nfoo()```, @alice please fix\n\n```js\n@bob\n```",
        "```js\nfoo()```: broken\n\n```\n@bob\n```\n@alice please fix",
        "```js\nfoo()```\n```\n@bob\n```\n@alice please fix",
        "```js\nconst fence = \"```\";\n```\n```md\nUse ``` to open a block\n```\n@alice please fix",
        "```\nfoo()```\n```\nbar()```\n@alice please fix",
        "```\nfoo()```\n```\n// @everyone hi```\n@alice go",
        "```js\nfoo()```\n```\nx\n```\n```\nbar()```\n@alice go",
        "> the build is red\n@alice please look",
        "~~~ @bob ~~~\n@alice go",
        "it`s broken @alice\nisn`t it",
        "- > log line\n@alice check",
    ] {
        assert_eq!(owner_mentions(text), ["alice"], "{text:?}");
    }
    for text in [
        "Use ```` to wrap a block that has ``` inside, @bob",
        "Use ```` to wrap a block that has ``` inside, @bob:\n````md\n```\n@everyone\n```\n````",
        "- ```` wraps a block that has ``` inside, @bob:\n````md\n@everyone\n````",
    ] {
        assert_eq!(owner_mentions(text), ["bob"], "{text:?}");
    }
}

#[test]
fn cjk_glue_and_spaced_names_follow_longest_spelling() {
    let named = |names: &[&str]| -> Vec<BotGroupMemberSummary> {
        names.iter().map(|name| member(name, name)).collect()
    };
    let hits = |names: &[&str], text: &str| -> Vec<String> {
        slugs_in(text, &named(names), "owner", "owner")
    };
    assert_eq!(hits(&["Sage", "Sage 봇", "Sage 봇에"], "@Sage 봇에x"), ["Sage"]);
    assert_eq!(hits(&["Sage", "Sage 봇"], "@Sage 봇에게"), ["Sage 봇"]);
    for text in [
        "@Sage에게",
        "@Sage님",
        "@Sageさん、",
        "@Sage看一下",
        "@Sage，看一下",
        "@Sage。",
        "请@Sage看一下",
        "확인은@Sage님",
        "レビュー@Sageさん",
        "@Sage，@Nobody",
        "@Sage ， @Nobody",
        "@Sage님 @Nobody님 확인",
    ] {
        assert_eq!(hits(&["Sage"], text), ["Sage"], "{text:?}");
    }
    for text in ["@Sagebrush에게", "@Sage(리뷰)", "@Sage봇(리뷰)", "@Sage봇「리뷰」", "@Sage봇-리뷰", "@Sage봇/리뷰", "@Sage봇x"] {
        assert!(hits(&["Sage", "Sage봇"], text).is_empty(), "{text:?}");
    }
    assert_eq!(hits(&["Sage", "Sage봇"], "@Sage봇에게"), ["Sage봇"]);
    assert_eq!(hits(&["Sage", "Sage봇"], "@Sage에게"), ["Sage"]);
    assert_eq!(hits(&["Sage", "Bob"], "@Sage和@Bob一起看"), ["Sage", "Bob"]);
    assert_eq!(hits(&["Sage", "Bob"], "请@everyone看"), ["Sage", "Bob"]);
    assert_eq!(hits(&["Sage", "Bob"], "@everyone에게"), ["Sage", "Bob"]);
    assert!(hits(&["Sage", "Sage，봇"], "@Sage，봇x").is_empty());
    assert!(hits(&["Everyone，봇", "Sage", "Bob"], "@Everyone，봇x").is_empty());
}

#[test]
fn list_item_block_quotes_hide_only_their_own_mentions() {
    for text in [
        "@Alice review these examples:\n\n- > @everyone please reply",
        "1. > @Bob check this\n2. @Alice review",
        "@Alice review\n- > @Bob “example\n@everyone please reply\n”",
        "- > log line\n@Alice check",
    ] {
        assert_eq!(owner_mentions(text), ["alice"], "{text:?}");
    }
    assert!(owner_mentions("- > @everyone please reply").is_empty());
}

#[test]
fn a_mention_glued_after_cjk_text_resolves_unless_it_is_a_web_address() {
    for text in [
        "请@alice看一下",
        "확인은@alice님",
        "レビュー@aliceさん",
        "前端/后端看https://example.com/目录，请@alice改",
    ] {
        assert_eq!(owner_mentions(text), ["alice"], "{text:?}");
    }
    assert_eq!(owner_mentions("@alice和@bob一起看"), ["alice", "bob"]);
    assert_eq!(owner_mentions("请@everyone看"), ["alice", "bob"]);
    assert!(owner_mentions("图标@2x和bob@alice https://example.com/目录@alice").is_empty());
}

struct Rig {
    eng: LocalEngine,
    paths: Paths,
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.paths.root);
    }
}

fn rig(tag: &str) -> Rig {
    let paths = Paths {
        root: std::env::temp_dir().join(format!(
            "tern_bot_group_rules_{tag}_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        )),
    };
    let eng = LocalEngine::open(paths.clone()).unwrap();
    eng.set_local_host_name("TT-PC-2");
    for (name, slug) in [("Orch", "orch"), ("Sage", "sage")] {
        eng.create_bot(CreateBotInput {
            host: "TT-PC-2".into(),
            name: name.into(),
            slug: Some(slug.into()),
            purpose: "test".into(),
            template: None,
            agent: Some("omp".into()),
            model: None,
            effort: None,
            role: None,
            default_cwd: None,
            working_dirs: Vec::new(),
        })
        .unwrap();
    }
    Rig { eng, paths }
}

fn rpc(r: &Rig, method: &str, params: Value) -> Result<Value, String> {
    let res = r.eng.handle_rpc(RpcRequest {
        id: "t".into(),
        method: method.into(),
        params,
    });
    match res.error {
        Some(e) => Err(e.code),
        None => Ok(res.result.unwrap()),
    }
}

fn create(r: &Rig, members: &[&str]) -> Result<Value, String> {
    rpc(r, "groups.create", json!({ "name": "Squad", "members": members }))
}

fn add(r: &Rig, gid: &str, bot: &str, bot_name: Option<&str>) -> Result<Value, String> {
    let mut params = json!({ "group_id": gid, "bot": bot });
    if let Some(n) = bot_name {
        params["bot_name"] = json!(n);
    }
    rpc(r, "groups.add_member", params)
}

#[test]
fn create_enforces_the_roster_rules_and_still_accepts_a_cross_host_group() {
    let r = rig("create");
    assert_eq!(create(&r, &[]).unwrap_err(), "group_needs_local_bot");
    assert_eq!(
        create(&r, &["linux-prod/ops-bot", "other/sage-2"]).unwrap_err(),
        "group_needs_local_bot"
    );
    assert_eq!(
        create(&r, &["TT-PC-2/orch", "local/orch"]).unwrap_err(),
        "group_bot_twice"
    );
    assert_eq!(
        create(&r, &["linux-prod/ops-bot", "tt-pc-2/orch", "TT-PC-2/orch"]).unwrap_err(),
        "group_bot_twice"
    );
    // A remote bot is named by its slug, which here spells the local "Orch" in another case.
    assert_eq!(
        create(&r, &["TT-PC-2/orch", "linux-prod/orch"]).unwrap_err(),
        "group_name_taken"
    );
    assert!(rpc(&r, "groups.list", json!({})).unwrap()["groups"].as_array().unwrap().is_empty());

    let group = create(&r, &["TT-PC-2/orch", "linux-prod/ops-bot"]).unwrap()["group"].clone();
    assert_eq!(group["members"].as_array().unwrap().len(), 2);
}

#[test]
fn add_member_refuses_duplicates_and_namesakes_but_admits_new_members() {
    let r = rig("add");
    let gid = create(&r, &["TT-PC-2/orch", "linux-prod/ops-bot"]).unwrap()["group"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    assert_eq!(add(&r, &gid, "linux-prod/ops-bot", None).unwrap_err(), "group_bot_twice");
    assert_eq!(add(&r, &gid, "local/orch", None).unwrap_err(), "group_bot_twice");
    assert_eq!(add(&r, &gid, "linux-prod/other", Some("OPS-BOT")).unwrap_err(), "group_name_taken");
    assert_eq!(add(&r, &gid, "other/orch", None).unwrap_err(), "group_name_taken");
    assert_eq!(add(&r, "grp_missing", "TT-PC-2/sage", None).unwrap_err(), "group_not_found");

    let shown = rpc(&r, "groups.show", json!({ "id": gid })).unwrap();
    assert_eq!(shown["group"]["members"].as_array().unwrap().len(), 2);

    let grown = add(&r, &gid, "TT-PC-2/sage", None).unwrap();
    assert_eq!(grown["group"]["members"].as_array().unwrap().len(), 3);
}

#[test]
fn the_last_local_member_cannot_leave_but_a_remote_one_can() {
    let r = rig("remove");
    let gid = create(&r, &["TT-PC-2/orch", "linux-prod/ops-bot"]).unwrap()["group"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let remove = |bot: &str| rpc(&r, "groups.remove_member", json!({ "group_id": gid, "bot": bot }));

    assert_eq!(remove("TT-PC-2/orch").unwrap_err(), "group_needs_local_bot");
    assert_eq!(remove("linux-prod/ops-bot").unwrap()["removed"], true);

    add(&r, &gid, "TT-PC-2/sage", None).unwrap();
    assert_eq!(remove("local/orch").unwrap()["removed"], true);
    assert_eq!(remove("TT-PC-2/sage").unwrap_err(), "group_needs_local_bot");
}

#[test]
fn engine_mention_mail_tells_the_bot_how_and_when_to_hand_off() {
    let r = rig("mail");
    let res = rpc(
        &r,
        "groups.deliver_mention",
        json!({ "group_id": "g1", "group_name": "Squad", "bot_slug": "orch", "text": "hi", "handoff_depth": 2 }),
    )
    .unwrap();
    let body = res["mail"]["body"].as_str().unwrap();
    assert!(body.contains("tern-bot group post g1 --from TT-PC-2/orch --handoff-depth 2"));
    assert!(body.contains("final reply message"));
}

#[test]
fn delete_removes_group_with_roster_history_and_reports_missing() {
    let r = rig("delete");
    let gid = create(&r, &["TT-PC-2/orch", "linux-prod/ops-bot"]).unwrap()["group"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    r.eng
        .db
        .append_group_message(&gid, "owner", "owner", "hi @ops-bot", &[], 0)
        .unwrap();

    assert_eq!(
        rpc(&r, "groups.delete", json!({ "id": "Squad" })).unwrap()["deleted"],
        true
    );
    assert!(rpc(&r, "groups.list", json!({})).unwrap()["groups"].as_array().unwrap().is_empty());
    assert_eq!(
        rpc(&r, "groups.show", json!({ "id": gid })).unwrap_err(),
        "group_not_found"
    );
    assert!(r.eng.db.list_group_members(&gid).unwrap().is_empty());
    assert!(r.eng.db.list_group_messages(&gid, 20).unwrap().is_empty());

    let other = rpc(
        &r,
        "groups.create",
        json!({ "name": "Other", "members": ["TT-PC-2/sage"] }),
    )
    .unwrap()["group"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        rpc(&r, "groups.delete", json!({ "id": "Other" })).unwrap()["deleted"],
        true
    );
    assert_eq!(
        rpc(&r, "groups.delete", json!({ "id": other })).unwrap_err(),
        "group_not_found"
    );
}
