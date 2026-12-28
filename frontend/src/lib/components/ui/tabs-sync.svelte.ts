/**
 * Память и адрес строки Tabs: последняя открытая вкладка, последний пункт
 * каждой группы-меню и синхронизация с `?urlParam=`. Создавать при
 * инициализации компонента: внутри эффекты, их порядок важен.
 */
import { untrack } from 'svelte';
import { goto } from '$app/navigation';
import { tabMemoryKey, readTabMemory, writeTabMemory } from './tab-memory';
import { isMenuTab, leafIds, type Tab, type TabChild } from './tabs-model';

interface Source {
    tabs: () => Tab[];
    active: () => string;
    onchange: () => (id: string) => void;
    url: () => URL;
    urlParam: () => string | undefined;
    defaultTab: () => string | undefined;
    keepDefaultInUrl: () => boolean;
    memoryReady: () => boolean;
    persistKey: () => string | undefined;
    skipMemorySearchParams: () => string[];
    restoreMemory: () => boolean;
}

const MENU_MEMORY_PREFIX = 'ui.tabs.menuLast:';

export class TabsSync {
    // Last picked child per menu group — survives leaving to AWG/etc. (and reload).
    // One list per row, newest first; a group's entry is the first id that belongs
    // to it, so the group's id, label and child set may change with access level.
    #menuMemory = $state<string[] | null>(null);

    // Gates the outbound URL writer until the inbound effect has had a chance
    // to apply (or rule out) the value from the URL. Conditional tabs whose
    // visibility depends on async stores ($systemInfo.isOS5,
    // $systemInfo.singbox.installed) arrive AFTER mount,
    // so a deep-linked `?tab=policy` may not yet match any known tab on the
    // first inbound run. Without this flag, the outbound effect would
    // overwrite `?tab=policy` with the default tab's empty URL before the
    // conditional tab appears, losing the deep-link value.
    #urlConsumed = $state(false);
    // The remembered tab is restored once, when the page reports its tabs as
    // known (memoryReady), or never if a click or a `?urlParam=` value (even an
    // unknown one) comes first. A remembered tab that appears later does not
    // pull the user away.
    #memoryChecked = $state(false);

    constructor(private src: Source) {
        // Persist the open tab once restore is settled, like the menu child below:
        // clicks, URL and parent switches alike. A rejected click leaves `active`
        // unchanged and is not stored.
        $effect(() => {
            const key = src.persistKey();
            if (key && this.#memoryChecked) writeTabMemory(tabMemoryKey(key), src.active());
        });

        // Persist last child while the group is active (incl. URL / programmatic switches).
        $effect(() => {
            for (const tab of src.tabs()) {
                if (!isMenuTab(tab)) continue;
                const child = tab.children?.find((c) => c.id === src.active());
                if (child) this.#rememberMenuChild(tab, child.id);
            }
        });

        // Inbound sync: URL → onchange. Triggers on mount, browser back/forward,
        // and any external goto() touching this query param. A value that matches
        // no tab once the page knows its tabs (memoryReady) opens nothing: the
        // outbound effect replaces it with the open tab. `active` is read via untrack
        // so this effect does NOT re-fire when the parent updates active —
        // otherwise on a click the inbound effect would race the outbound one
        // (declaration order: inbound first), see stale URL, and override the
        // user's selection by calling onchange with the previous tab.
        //
        // Sets urlConsumed in every terminal branch except "tab not yet known" —
        // that branch leaves urlConsumed=false so outbound holds off until
        // `tabs` or memoryReady updates (the effect re-fires on both).
        // The param going from a value to absent is a navigation to the bare page
        // (menu item, back button): open the default tab. Our own writeUrl drops the
        // param only for the default tab, so it never triggers a switch here.
        // Plain let on purpose: a reactive copy would re-run this effect.
        let prevFromUrl: string | null | undefined;
        $effect(() => {
            const urlParam = src.urlParam();
            if (!urlParam) { this.#urlConsumed = this.#restoreLastTab(); return; }
            const fromUrl = src.url().searchParams.get(urlParam);
            const wasSet = prevFromUrl != null;
            prevFromUrl = fromUrl;
            if (fromUrl == null) {
                const fallback = src.defaultTab() ?? src.tabs()[0]?.id;
                if (wasSet && fallback && fallback !== untrack(src.active)) src.onchange()(fallback);
                this.#urlConsumed = this.#restoreLastTab();
                return;
            }
            this.#memoryChecked = true;
            if (fromUrl === untrack(src.active)) { this.#urlConsumed = true; return; }
            const known = src.tabs().some((t) => leafIds(t).includes(fromUrl));
            this.#urlConsumed = known || src.memoryReady();
            if (known) src.onchange()(fromUrl);
        });

        // Outbound sync: active prop → URL. Catches programmatic changes
        // (e.g. parent bouncing off a hidden tab). No-op when URL already
        // matches via writeUrl's own guard. Holds off until inbound has
        // consumed the URL value to avoid clobbering deep links to async tabs.
        $effect(() => {
            if (!src.urlParam()) return;
            if (!this.#urlConsumed) return;
            this.#writeUrl(src.active());
        });
    }

    /** Клик по вкладке: запомненная вкладка уже не восстанавливается. */
    picked() {
        this.#memoryChecked = true;
    }

    menuChild(tab: Tab): TabChild | undefined {
        const kids = tab.children;
        if (!kids?.length) return undefined;
        const activeHit = kids.find((c) => c.id === this.src.active());
        if (activeHit) return activeHit;
        const mem = this.src.persistKey() ? this.#storedMenuChildren().find((id) => kids.some((c) => c.id === id)) : undefined;
        return kids.find((c) => c.id === mem) ?? kids[0];
    }

    #storedMenuChildren(): string[] {
        if (this.#menuMemory) return this.#menuMemory;
        try {
            const raw = JSON.parse(localStorage.getItem(MENU_MEMORY_PREFIX + this.src.persistKey()) ?? '[]');
            return Array.isArray(raw) ? raw : [];
        } catch {
            return []; // private mode, no storage, foreign value
        }
    }

    #rememberMenuChild(tab: Tab, childId: string) {
        const persistKey = this.src.persistKey();
        if (!persistKey) return;
        const ids = leafIds(tab);
        if (!ids.includes(childId)) return;
        const stored = this.#storedMenuChildren();
        if (stored.find((id) => ids.includes(id)) === childId) return;
        const next = [childId, ...stored.filter((id) => id !== childId && !ids.includes(id))];
        this.#menuMemory = next;
        try {
            localStorage.setItem(MENU_MEMORY_PREFIX + persistKey, JSON.stringify(next));
        } catch {
            /* private mode */
        }
    }

    // Returns false while restore is pending: the outbound URL writer holds off,
    // so a parent's early bounce off a hidden default tab (OS4 `dns`) does not
    // land in the URL and cancel the restore. Cost: if memoryReady never comes
    // (status fetch failed), parent switches skip the URL until the first click.
    #restoreLastTab(): boolean {
        const persistKey = this.src.persistKey();
        if (!persistKey || this.#memoryChecked) return true;
        if (!this.src.memoryReady()) return false;
        this.#memoryChecked = true;
        // Caller deep-link params and an explicit page preference win.
        const query = this.src.url().searchParams;
        if (!this.src.restoreMemory() || this.src.skipMemorySearchParams().some((key) => query.has(key))) return true;
        const saved = readTabMemory(tabMemoryKey(persistKey), this.src.tabs().flatMap(leafIds));
        if (saved && saved !== untrack(this.src.active)) this.src.onchange()(saved);
        return true;
    }

    #writeUrl(id: string) {
        const urlParam = this.src.urlParam();
        if (!urlParam) return;
        const current = this.src.url();
        const url = new URL(current);
        const fallback = this.src.defaultTab() ?? this.src.tabs()[0]?.id;
        if (id === fallback && !this.src.keepDefaultInUrl()) {
            url.searchParams.delete(urlParam);
        } else {
            url.searchParams.set(urlParam, id);
        }
        const nextSearch = url.searchParams.toString();
        const currentSearch = current.searchParams.toString();
        if (
            url.pathname === current.pathname &&
            nextSearch === currentSearch &&
            url.hash === current.hash
        ) return;
        const target = url.pathname + (nextSearch ? `?${nextSearch}` : '') + url.hash;
        void goto(target, { replaceState: true, keepFocus: true, noScroll: true });
    }
}
