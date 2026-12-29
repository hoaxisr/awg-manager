//! Follows the rule lists of shoes and names the ones that fail.

use super::*;

impl Manager {
    /// Follows the lists while the model routes by them (B59).
    pub(super) fn follow_lists(&mut self) {
        self.watch_again = true;
        self.open_watch();
    }

    fn open_watch(&mut self) {
        if !self.model().routes_by_lists() {
            self.unfollow_lists();
            return;
        }
        let Some((config, _)) = &self.wanted else {
            return;
        };
        if self.watch.is_some() {
            return;
        }
        self.watches += 1;
        let watch = self.watches;
        let tx = self.host.tx.clone();
        let client = Arc::new(Client::new(&config.controller));
        match lists::watch(client, move |told| {
            let _ = tx.send(Msg::Lists { watch, told });
        }) {
            Ok(closer) => self.watch = Some((watch, closer)),
            Err(e) => self.lists_lost("notOpened", e),
        }
    }

    pub(super) fn unfollow_lists(&mut self) {
        if let Some((_, closer)) = self.watch.take() {
            closer.close();
        }
        self.lists_error = None;
    }

    pub(super) fn lists_told(&mut self, watch: u64, told: Result<Lists, ControllerError>) {
        if self.watch.as_ref().is_none_or(|(w, _)| *w != watch) {
            return;
        }
        match told {
            Ok(lists) => {
                // Not for the same ones: a stream that ends each time after its
                // first answer would be opened on and on.
                self.watch_again |= self.lists.as_ref() != Some(&lists);
                self.lists = Some(lists);
                self.lists_error = None;
            }
            // A shoes that goes on gives no reason to converge: one more try is
            // made at once.
            Err(e) if std::mem::take(&mut self.watch_again) => {
                log::warn(format_args!("the rule lists are followed anew: {e}"));
                self.watch = None;
                self.open_watch();
            }
            // The next reason to converge follows them again.
            Err(e) => {
                self.watch = None;
                self.lists_lost("lost", e);
            }
        }
        self.sync_routes();
    }

    fn lists_lost(&mut self, code: &'static str, error: ControllerError) {
        let message = format!("the addresses of the rule lists are not followed: {error}");
        log::warn(&message);
        self.lists_error = Some(Problem {
            code,
            message,
            list: None,
        });
    }

    pub(super) fn list_failed(&mut self, name: &str, error: &str) {
        let model = self.store.get().model.clone();
        // The name the module wrote is a tag.
        let set = model.rule_sets.iter().find(|s| s.tag == name);
        let list = set.map(|s| FailedList {
            tag: s.tag.clone(),
            url: rulelist::shown_url(&s.url),
            via: s.via.clone(),
        });
        let mut error = error.to_owned();
        if let (Some(set), Some(list)) = (set, &list) {
            error = error.replace(&set.url, &list.url);
        }
        let name = list.as_ref().map_or("?", |l| l.tag.as_str());
        let via = list.as_ref().and_then(|l| l.via.as_ref());
        let mut advice = match via {
            None => "It can be downloaded through a tunnel".to_owned(),
            Some(Exit::Tunnel(_)) => "Check the tunnel".to_owned(),
            Some(Exit::Iface(_)) => "Check the connection in the router".to_owned(),
        };
        // shoes waits for the router to open the way into its TUN (B48). What
        // it still refuses then, a rejecting route keeps closed (Q17).
        if error.contains("the route to ")
            && (error.contains(" is refused") || error.contains("leads into shoes' own TUN"))
        {
            advice.push_str(
                ". The router refuses the way to the server: if a rule routes or blocks its \
                 address, put a direct rule with that address before it and enable again",
            );
        }
        if via.is_none() {
            advice.push_str(
                ". A list kept on disk (ruleCacheDir) needs no download at a start once a copy \
                 is there",
            );
        }
        let message = format!("the rule list {name} could not be downloaded: {error}. {advice}");
        self.problem("shoes.rule_list", message);
        if let Some(last) = &mut self.last_error {
            last.rule_list = list;
        }
    }

    /// shoes runs with the model: of the module's own directory the files of
    /// other lists go, and all that shoes put there when the model keeps no
    /// lists in it (B56).
    pub(super) fn tidy_rule_cache(&self) {
        let model = self.model();
        let own = self.data_dir.join(RULE_CACHE_DIR);
        let used = model.cache_dir(&self.data_dir).ok().flatten();
        // A link to the module's directory is that directory.
        let real = |dir: &PathBuf| fs::canonicalize(dir).ok();
        let kept_here = used
            .as_ref()
            .is_some_and(|u| *u == own || real(u).is_some() && real(u) == real(&own));
        let done = if kept_here {
            rulelist::prune(&own, &model.rule_sets)
        } else {
            rulelist::clear(&own)
        };
        if let Err(e) = done {
            log::warn(format_args!("old rule lists were not removed: {e}"));
        }
    }
}
