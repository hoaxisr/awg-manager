<script lang="ts">
	import { tick, untrack } from 'svelte';
	import { page } from '$app/stores';
	import { Star, Search, ChevronDown, ChevronRight, Settings2, X } from 'lucide-svelte';
	import { m } from '$lib/i18n';
	import { NdwIcon } from '$lib/components/ui';
	import { navCollapsed } from '$lib/stores/navCollapsed';
	import { watchFircStatus } from '$lib/stores/firc';
	import { activeNavItemId, byId, filterSections, type NavSection } from './navMenu';
	import { preferences, preferenceKey, sections, selectedView, toggle } from './navPreferences';
	import { indicators } from './navIndicators';
	import NavEditor from './NavEditor.svelte';

	interface Props {
		mobileOpen: boolean;
		onCloseMobile: () => void;
		onOpenMobile?: () => void;
		updateAvailable: boolean;
	}
	let { mobileOpen, onCloseMobile, onOpenMobile, updateAvailable }: Props = $props();
	let query = $state(''),
		editing = $state(false),
		fly = $state(''),
		cursor = $state(-1);
	let input: HTMLInputElement | undefined = $state(),
		nav: HTMLElement,
		editorButton: HTMLButtonElement;
	let trigger: HTMLButtonElement | undefined;
	const mini = $derived($navCollapsed && !mobileOpen);
	const activeId = $derived(
		activeNavItemId($page.url, $selectedView?.path === $page.url.pathname ? $selectedView.view : undefined),
	);
	const shown = $derived.by(() => {
		const groups = filterSections(sections($preferences), query);
		if (!query && $preferences.favorites.length)
			groups.unshift({
				id: 'favorites',
				icon: 'stat',
				label: m.nav_fav_title,
				items: $preferences.favorites.map((i) => byId.get(i)!),
			});
		return groups;
	});
	const focusId = $derived(cursor < 0 ? undefined : shown.flatMap((s) => s.items)[cursor]?.id);
	const activeGroup = $derived($preferences.groups.find((g) => g.items.includes(activeId ?? ''))?.id);
	$effect(() => watchFircStatus());
	$effect(() => {
		const current = activeGroup;
		const url = $page.url.href;
		if (!url) return;
		untrack(() => {
			fly = '';
			query = '';
			cursor = -1;
			if (current && !$preferences.expanded.includes(current)) fold(current);
			void tick().then(() => nav?.querySelector('[aria-current="page"]')?.scrollIntoView?.({ block: 'nearest' }));
		});
	});
	$effect(() => {
		if (!mobileOpen) return;
		const old = document.body.style.overflow;
		document.body.style.overflow = 'hidden';
		return () => {
			document.body.style.overflow = old;
			query = '';
			cursor = -1;
		};
	});
	function fold(key: string) {
		preferences.update((p) => ({ ...p, expanded: toggle(p.expanded, key) }));
	}
	function pin(key: string) {
		preferences.update((p) => ({ ...p, favorites: toggle(p.favorites, key) }));
	}
	function expand(g: NavSection, e: MouseEvent) {
		if (mini) {
			trigger = e.currentTarget as HTMLButtonElement;
			fly = fly === g.id ? '' : g.id;
			if (fly) void tick().then(() => nav.querySelector<HTMLAnchorElement>('.fly a')?.focus());
		} else if (!query) fold(g.id);
	}
	function storage(e: StorageEvent) {
		if (e.key === preferenceKey || e.key === null) preferences.init();
		if (e.key === 'awg-manager-nav-collapsed' || e.key === null) navCollapsed.init();
	}
	async function search() {
		if (window.matchMedia?.('(max-width: 960px)').matches) onOpenMobile?.();
		else if (mini) navCollapsed.set(false);
		await tick();
		input?.focus();
	}
	function onKeydown(e: KeyboardEvent) {
		if (
			e.defaultPrevented ||
			e.isComposing ||
			e.ctrlKey ||
			e.metaKey ||
			e.altKey ||
			editing ||
			document.querySelector('[role="dialog"],dialog[open]')
		)
			return;
		if (e.key === 'Escape') {
			if (query) {
				query = '';
				cursor = -1;
				input?.focus();
			} else if (fly) {
				fly = '';
				trigger?.focus();
			} else if (mobileOpen) onCloseMobile();
			return;
		}
		if (e.target === input && input) {
			if (!query) return;
			const links = nav.querySelectorAll<HTMLAnchorElement>('.item');
			if (links.length && ['ArrowDown', 'ArrowUp', 'Enter'].includes(e.key)) {
				e.preventDefault();
				if (e.key === 'Enter') {
					links[cursor < 0 ? 0 : cursor]?.click();
					return;
				}
				cursor =
					cursor < 0
						? e.key === 'ArrowDown'
							? 0
							: links.length - 1
						: (cursor + (e.key === 'ArrowDown' ? 1 : -1) + links.length) % links.length;
				links[cursor].scrollIntoView?.({ block: 'nearest' });
			}
			return;
		}
		if (
			e.key !== '/' ||
			e.shiftKey ||
			$page.url.pathname === '/terminal' ||
			$page.url.searchParams.get('view') === 'terminal'
		)
			return;
		if (
			e.target instanceof Element &&
			e.target.closest('input,textarea,select,[contenteditable],.xterm,[role="textbox"],.cm-editor')
		)
			return;
		e.preventDefault();
		void search();
	}
	function outside(e: Event) {
		if (fly && e.target instanceof Node && !nav.contains(e.target)) fly = '';
	}
	function closeEdit() {
		editing = false;
		void tick().then(() => editorButton?.focus());
	}
</script>

<svelte:window onkeydown={onKeydown} onstorage={storage} onpointerdown={outside} onfocusin={outside} />
{#if mobileOpen}<button class="shade" type="button" aria-label={m.nav_hide_menu()} onclick={onCloseMobile}
	></button>{/if}
<nav bind:this={nav} class="sidebar" class:mini class:mobile-open={mobileOpen} aria-label={m.header_nav_aria()}>
	{#if mini}
		<button class="control" title={m.nav_filter()} aria-label={m.nav_filter()} onclick={search}>
			<Search size={19} />
		</button>
	{:else}
		<div class="search">
			<Search size={17} /><input
				bind:this={input}
				type="search"
				aria-label={m.nav_filter()}
				placeholder={m.nav_filter()}
				value={query}
				oninput={(e) => {
					query = e.currentTarget.value;
					cursor = -1;
				}}
			/>
			{#if query}<button
					aria-label={m.common_close()}
					onclick={() => {
						query = '';
						cursor = -1;
						input?.focus();
					}}
				>
					<X size={15} />
				</button>{:else}<span>/</span>{/if}
		</div>
	{/if}
	<div class="sections">
		{#each shown as g (g.id)}
			{@const fav = g.id === 'favorites'}
			{@const open = mini ? fly === g.id : !!query || $preferences.expanded.includes(g.id)}
			<button
				class="sec"
				class:highlight={(!open || mini) && activeGroup === g.id}
				aria-expanded={open}
				aria-label={g.label()}
				title={g.label()}
				onclick={(e) => expand(g, e)}
			>
				{#if fav}<Star size={21} />{:else}<NdwIcon name={g.icon} />{/if}
				{#if !mini}<span>{g.label()}</span>{#if !query}{#if open}<ChevronDown size={16} />{:else}<ChevronRight
								size={16}
							/>{/if}{/if}{/if}
			</button>
			{#if open}
				<div class:fly={mini}>
					{#if mini}<strong>{g.label()}</strong>{/if}
					{#each g.items as item (item.id)}
						{@const pinned = $preferences.favorites.includes(item.id)}
						{@const value = $indicators[item.id]}
						{@const title = item.label()}
						<div class="entry" class:current={activeId === item.id} class:focusrow={cursor >= 0 && focusId === item.id}>
							<a
								class="item"
								href={item.href}
								aria-describedby={value === undefined ? undefined : `nav-${g.id}-${item.id}`}
								title={typeof value === 'boolean' ? (value ? m.nav_running() : m.nav_stopped()) : value}
								aria-current={!fav && item.id === activeId ? 'page' : undefined}
								onclick={(e) => {
									if (!e.ctrlKey && !e.metaKey && new URL(item.href, $page.url).href === $page.url.href) {
										query = '';
										fly = '';
										if (mobileOpen) onCloseMobile();
									}
								}}
							>
								{title}
								{#if item.id === 'updates' && updateAvailable}
									<span class="dot update" data-update-dot aria-hidden="true"></span>
								{:else if typeof value === 'string'}<small aria-hidden="true">{value}</small>
								{:else if typeof value === 'boolean'}<span
										class="dot"
										class:ok={value}
										title={value ? m.nav_running() : m.nav_stopped()}
										aria-hidden="true"
									></span>{/if}
							</a>
							{#if value !== undefined}<span hidden id={`nav-${g.id}-${item.id}`}>
									{typeof value === 'boolean' ? (value ? m.nav_running() : m.nav_stopped()) : value}
								</span>{/if}
							<button
								class="pin"
								class:pinned
								aria-label={(pinned ? m.nav_unpin() : m.nav_pin()) + ' · ' + title}
								title={pinned ? m.nav_unpin() : m.nav_pin()}
								aria-pressed={pinned}
								onclick={() => pin(item.id)}
							>
								<Star size={15} fill={pinned ? 'currentColor' : 'none'} />
							</button>
						</div>
					{/each}
				</div>
			{/if}
		{:else}<p role="status">{m.nav_nothing()}</p>{/each}
	</div>
	<div class="foot">
		<button
			class="control"
			onclick={() => {
				fly = '';
				query = '';
				if (mobileOpen) onCloseMobile();
				else navCollapsed.set(!mini);
			}}
			aria-label={mini ? m.nav_show_menu() : m.nav_hide_menu()}
		>
			<NdwIcon name={mini ? 'right_narrow' : 'left_narrow'} />{#if !mini}{m.nav_hide_menu()}{/if}
		</button>
		<button
			class="control"
			bind:this={editorButton}
			title={m.nav_edit_layout()}
			aria-label={m.nav_edit_layout()}
			onclick={() => {
				fly = '';
				editing = true;
			}}
		>
			<Settings2 size={19} />
		</button>
	</div>
</nav>
{#if editing}<NavEditor onclose={closeEdit} />{/if}

<style>
	.sidebar {
		display: flex;
		flex-direction: column;
		width: var(--app-sidebar-width);
		height: 100%;
		background: var(--color-bg-tertiary);
		border-right: 1px solid var(--color-border);
		color: var(--color-text-primary);
	}
	button {
		cursor: pointer;
		color: var(--color-accent);
	}
	button:focus-visible,
	a:focus-visible {
		outline: 2px solid var(--color-accent);
		outline-offset: -2px;
	}
	.mini {
		width: var(--app-sidebar-width-mini);
	}
	.sections {
		flex: 1;
		overflow-y: auto;
		scrollbar-width: thin;
		padding-bottom: 10px;
	}
	.sec,
	.control,
	.entry,
	.item,
	.foot,
	.search,
	.pin {
		display: flex;
		align-items: center;
	}
	.sec,
	.control {
		gap: 9px;
		padding: 8px 14px;
		min-height: 40px;
	}
	.sec {
		width: 100%;
		text-transform: uppercase;
		text-align: left;
		font-size: 12px;
		font-weight: 500;
		margin-top: 3px;
	}
	.sec span {
		flex: 1;
	}
	.sec:hover,
	.control:hover,
	.entry:hover,
	.current,
	.highlight,
	.focusrow {
		background: var(--color-bg-hover);
	}
	.entry {
		border-radius: 5px;
		margin: 0 6px;
	}
	.item {
		flex: 1;
		gap: 4px;
		padding: 7px 0 7px 34px;
		font-size: 14px;
		color: inherit;
		text-decoration: none;
		overflow-wrap: anywhere;
		min-width: 0;
	}
	.current .item {
		color: var(--color-accent);
		font-weight: 500;
	}
	.pin {
		padding: 7px;
		opacity: 0;
	}
	.pin.pinned,
	.entry:hover .pin,
	.entry:focus-within .pin {
		opacity: 1;
	}
	.pinned {
		color: var(--ndwu-color-brand-50);
	}
	.dot,
	small {
		margin-left: auto;
	}
	.dot {
		width: 8px;
		height: 8px;
		flex-shrink: 0;
		border-radius: 50%;
		background: var(--ndwu-color-gray-30);
	}
	.update {
		background: var(--color-accent);
	}
	.ok {
		background: var(--ndwu-color-green-60);
	}
	.search {
		margin: 13px 12px 5px;
		padding: 0 9px;
		border: 1px solid var(--color-border);
		border-radius: 5px;
		gap: 7px;
		background: var(--color-bg-primary);
	}
	.search input {
		flex: 1;
		min-width: 0;
		padding: 7px 0;
		font: inherit;
		font-size: 14px;
		background: none;
		border: none;
	}
	.search input::-webkit-search-cancel-button {
		display: none;
	}
	.foot {
		border-top: 1px solid var(--color-border);
		justify-content: space-between;
	}
	.mini .foot {
		flex-direction: column-reverse;
	}
	.mini .sec,
	.mini .control {
		justify-content: center;
		width: 100%;
	}
	.fly {
		position: fixed;
		left: var(--app-sidebar-width-mini);
		top: var(--app-header-height);
		max-height: calc(100dvh - var(--app-header-height));
		overflow: auto;
		width: var(--app-sidebar-width);
		background: var(--color-bg-tertiary);
		box-shadow: 0 4px 14px #0002;
		padding: 12px 0;
	}
	.fly strong,
	p {
		padding: 12px;
	}
	.fly .item {
		padding-left: 12px;
	}
	.shade {
		display: none;
	}
	@media (hover: none), (max-width: 960px) {
		.pin {
			opacity: 1;
			min-width: 36px;
			justify-content: center;
		}
		.sec,
		.item,
		.pin {
			min-height: 42px;
		}
	}
	@media (max-width: 960px) {
		.sidebar {
			display: none;
		}
		.sidebar.mobile-open {
			display: flex;
			position: fixed;
			top: var(--app-header-height);
			bottom: 0;
			left: 0;
			z-index: var(--z-drawer);
			height: auto;
			width: min(90vw, 320px);
			padding-bottom: env(safe-area-inset-bottom);
		}
		.shade {
			display: block;
			position: fixed;
			inset: var(--app-header-height) 0 0 0;
			z-index: var(--z-drawer-backdrop);
			background: rgba(0, 0, 0, 0.25);
		}
		.search input {
			font-size: 16px;
		}
	}
</style>
