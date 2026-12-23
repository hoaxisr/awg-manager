<script lang="ts">
	// Терминал (rust/crates/awgm-mod-terminal/BEHAVIOR.md): экран, полоса и ряд клавиш вокруг
	// одного Link. Сеанс живёт на роутере; страница закрывает его, только когда с неё уходят (B17).
	import { onDestroy, onMount } from 'svelte';
	import { MediaQuery } from 'svelte/reactivity';
	import { afterNavigate, beforeNavigate, goto } from '$app/navigation';
	import { m } from '$lib/i18n';
	import { Button, Modal } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import {
		browserDeps,
		createLink,
		focusInside,
		forgetSecrets,
		hasSecrets,
		keyBytes,
		loadFontSize,
		saveFontSize,
		secret,
		SecretPrompt,
		TerminalBar,
		TerminalKeys,
		TerminalNotice,
		TerminalScreen,
		withCtrl,
		type Link,
		type Phase,
		type SecretKind,
	} from '$lib/modules/terminal';

	const narrow = new MediaQuery('max-width: 760px');

	let screen: TerminalScreen;
	let link: Link | undefined;

	let phase = $state<Phase>('connecting');
	let reason = $state('');
	let fontSize = $state(loadFontSize(localStorage));
	let full = $state(false);
	let saved = $state(hasSecrets(sessionStorage));
	/** Ctrl с ряда клавиш: действует на одну следующую букву. */
	let ctrl = $state(false);
	let asking = $state.raw<{ kind: SecretKind; answer: (value: string | null) => void } | null>(null);
	/** Куда уходят, пока открыт вопрос «Закрыть терминал?». */
	let leaveTo = $state.raw<URL | null>(null);
	/** Страницу снимает переход, а не оболочка панели (экран «нет связи», конец сессии). */
	let left = false;
	/** Видимая часть окна: экранная клавиатура окно не уменьшает, а перекрывает. */
	let visible = $state.raw<{ height: number; top: number } | null>(null);

	onMount(() => {
		const l = createLink(browserDeps(screen));
		link = l;
		l.subscribe(() => {
			phase = l.phase;
			reason = l.reason;
		});
		l.connect();
		screen.focus();

		const view = window.visualViewport;
		const measure = () => {
			// При увеличении щипком высота меньше во столько же раз, а сдвиг — это прокрутка пользователя.
			if (view) visible = { height: view.height * view.scale, top: view.scale === 1 ? view.offsetTop : 0 };
		};
		view?.addEventListener('resize', measure);
		view?.addEventListener('scroll', measure);
		return () => {
			view?.removeEventListener('resize', measure);
			view?.removeEventListener('scroll', measure);
		};
	});

	onDestroy(() => {
		// Обрыв сеанс не закрывает (B16, B32): страницу, снятую оболочкой, он ждёт на роутере.
		if (left) link?.leave();
		link?.destroy();
	});

	// SvelteKit в конце перехода уводит фокус на `body`.
	afterNavigate(() => screen.focus());

	beforeNavigate((nav) => {
		// Уход из панели спрашивает `beforeunload`; ссылка на эту же страницу её не снимает.
		if (nav.willUnload || nav.to?.route.id === nav.from?.route.id) return;
		if (nav.to && link?.hasSession()) {
			nav.cancel();
			leaveTo = nav.to.url;
		} else {
			left = true;
		}
	});

	function beforeUnload(e: BeforeUnloadEvent) {
		if (!link?.hasSession()) return;
		e.preventDefault();
		// До Chrome 119 вопрос задаёт только `returnValue`.
		e.returnValue = true;
	}

	function leave(to: URL) {
		link?.leave();
		void goto(to);
	}

	function stay() {
		leaveTo = null;
		screen.focus();
	}

	function connect(opts: { takeover: boolean }) {
		link?.connect(opts);
		screen.focus();
	}

	function ondata(data: string) {
		// Одним знаком приходит набранная буква; ответы xterm и вставка — длиннее и Ctrl не тратят.
		if (ctrl && data.length === 1) {
			ctrl = false;
			data = withCtrl(data) ?? data;
		}
		link?.send(data);
	}

	function onkey(key: Parameters<typeof keyBytes>[0]) {
		ctrl = false;
		link?.send(keyBytes(key, screen.appCursor()));
	}

	function setFont(size: number) {
		fontSize = size;
		saveFontSize(localStorage, size);
	}

	async function paste() {
		try {
			// По HTTP `navigator.clipboard` нет, по HTTPS чтение могут запретить.
			screen.paste(await navigator.clipboard.readText());
		} catch {
			notifications.info(m.m_terminal_paste_hint());
		}
		screen.focus();
	}

	/** B34: только по нажатию, никогда по тексту на экране. */
	async function enterSecret(kind: SecretKind) {
		const value = await secret(kind, sessionStorage, (k) => new Promise((answer) => (asking = { kind: k, answer })));
		asking = null;
		saved = hasSecrets(sessionStorage);
		if (value !== null) link?.send(`${value}\r`);
		screen.focus();
	}

	function forget() {
		forgetSecrets(sessionStorage);
		saved = false;
		screen.focus();
	}

	function clear() {
		screen.clear();
		// Приглашение и полноэкранную программу перерисует сама оболочка.
		link?.send('\x0c');
		screen.focus();
	}

	function restart() {
		void link?.restart();
		screen.focus();
	}
</script>

<svelte:head>
	<title>{m.m_terminal_page_title()}</title>
</svelte:head>

<svelte:window onbeforeunload={beforeUnload} />

<div
	class="terminal"
	class:full={full && !narrow.current}
	data-theme="dark"
	style:--visible={visible && `${visible.height}px`}
	style:top={visible && `${visible.top}px`}
>
	<TerminalBar
		{phase}
		narrow={narrow.current}
		{fontSize}
		{full}
		hasSecrets={saved}
		onfind={(text) => screen.find(text)}
		onfull={() => (full = !full)}
		onfont={setFont}
		onpaste={paste}
		onsecret={enterSecret}
		onforget={forget}
		onclear={clear}
		onrestart={restart}
	/>
	<div class="body">
		<TerminalScreen bind:this={screen} {fontSize} {ondata} onresize={(cols, rows) => link?.resize(cols, rows)} />
		<TerminalNotice {phase} {reason} onconnect={connect} />
	</div>
	{#if narrow.current}
		<TerminalKeys {ctrl} onctrl={() => (ctrl = !ctrl)} {onkey} />
	{/if}
</div>

{#if asking}
	<SecretPrompt kind={asking.kind} onanswer={asking.answer} />
{/if}

{#if leaveTo}
	{@const to = leaveTo}
	<Modal open size="sm" title={m.m_terminal_leave_title()} onclose={stay}>
		<p class="leave">{m.m_terminal_leave_text()}</p>
		{#snippet actions()}
			<div class="actions" use:focusInside>
				<Button size="md" variant="primary" onclick={stay}>{m.routing_page_stay()}</Button>
				<Button size="md" onclick={() => leave(to)}>{m.common_close()}</Button>
			</div>
		{/snippet}
	</Modal>
{/if}

<style>
	/* Всегда тёмная, цвета макета (B35): из этих же токенов берут цвет ui-компоненты внутри. */
	.terminal {
		--color-bg-primary: #14181d;
		--color-bg-secondary: #222930;
		--color-bg-tertiary: #1c2229;
		--color-bg-hover: #2b333c;
		--color-border: #2b333c;
		--color-text-primary: #d6dde4;
		--color-text-muted: #8b98a5;
		--color-accent: #4aa8e0;
		--color-success: #4cc38a;
		--color-warning: #e2b84b;
		--color-error: #e5686f;
		--ndwu-color-gray-40: #8b98a5;
		--ndwu-color-brand-5: #2b333c;

		position: relative;
		display: flex;
		flex-direction: column;
		height: calc(var(--visible, 100dvh) - var(--app-header-height));
		background: var(--color-bg-primary);
		color: var(--color-text-primary);
		color-scheme: dark;
	}

	.terminal.full {
		position: fixed;
		inset: 0 0 auto;
		z-index: var(--z-full-overlay);
		height: var(--visible, 100dvh);
	}

	.body {
		position: relative;
		flex: 1;
		min-height: 0;
	}

	.leave {
		margin: 0;
	}

	/* Кнопки остаются прямыми участниками ряда Modal. */
	.actions {
		display: contents;
	}
</style>
