<script lang="ts">
	// Терминал (rust/crates/awgm-mod-terminal/BEHAVIOR.md): экран, полоса и ряд клавиш вокруг
	// одного Link. Сеанс живёт на роутере; страница закрывает его, только когда с неё уходят (B17).
	import { onDestroy, onMount } from 'svelte';
	import { MediaQuery } from 'svelte/reactivity';
	import { afterNavigate, beforeNavigate, goto } from '$app/navigation';
	import { m } from '$lib/i18n';
	import {
		browserDeps,
		createLink,
		forgetSecrets,
		hasSecrets,
		keyBytes,
		LeavePrompt,
		loadFontSize,
		PastePrompt,
		saveFontSize,
		secret,
		SecretPrompt,
		TerminalBar,
		TerminalKeys,
		TerminalNotice,
		TerminalScreen,
		watchKeyboard,
		withCtrl,
	} from '$lib/modules/terminal';
	import type { Keyboard, Link, Phase, SecretKind } from '$lib/modules/terminal';

	const narrow = new MediaQuery('max-width: 760px');
	/** Палец: экранная клавиатура есть и у планшета, и у телефона набок. */
	const coarse = new MediaQuery('pointer: coarse');

	let root: HTMLDivElement;
	let screen: TerminalScreen;
	let link: Link | undefined;

	let phase = $state<Phase>('connecting');
	let reason = $state('');
	/** При последней смене состояния на экране был текст. */
	let kept = $state(false);
	let fontSize = $state(loadFontSize(localStorage));
	let full = $state(false);
	let saved = $state(hasSecrets(sessionStorage));
	/** Ctrl с ряда клавиш: действует на одну следующую букву. */
	let ctrl = $state(false);
	let asking = $state.raw<{ kind: SecretKind; answer: (value: string | null) => void } | null>(null);
	/** Текст в окне вставки; `null` — окно закрыто. */
	let pasting = $state<string | null>(null);
	/** Продолжение ухода, пока открыт вопрос «Закрыть терминал?». */
	let leaveTo = $state.raw<(() => void) | null>(null);
	/** Страницу снимает переход, а не оболочка панели (экран «нет связи», конец сессии). */
	let left = false;
	let removed = false;
	let keyboard = $state.raw<Keyboard>({ covered: 0, top: 0 });

	onMount(() => {
		const l = createLink(browserDeps(screen));
		link = l;
		l.subscribe(() => {
			// `leave()` при снятии страницы известит, когда экрана уже нет.
			if (removed) return;
			phase = l.phase;
			reason = l.reason;
			kept = screen.hasText();
		});
		l.connect();
		screen.focus();

		return watchKeyboard(root.parentElement!, (next) => (keyboard = next));
	});

	onDestroy(() => {
		removed = true;
		// Обрыв сеанс не закрывает (B16, B32): страницу, снятую оболочкой, он ждёт на роутере.
		if (left) link?.leave();
		link?.destroy();
	});

	afterNavigate(() => {
		// Переход закончился здесь же: страницу он не снял.
		left = false;
		// SvelteKit в конце перехода уводит фокус на `body`.
		screen.focus();
	});

	beforeNavigate((nav) => {
		// Уход из панели спрашивает `beforeunload`; ссылка на эту же страницу её не снимает.
		if (nav.willUnload || nav.to?.route.id === nav.from?.route.id) return;
		if (nav.to && link?.hasSession()) {
			const { url } = nav.to;
			const delta = nav.type === 'popstate' ? nav.delta : undefined;
			nav.cancel();
			// «Назад» — шагом по истории: `goto` добавил бы запись, и следующее «Назад» вернуло бы сюда.
			leaveTo = () => {
				link?.leave();
				if (delta) history.go(delta);
				else void goto(url);
			};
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

	function stay() {
		leaveTo = null;
		screen.focus();
	}

	function connect(opts: { takeover: boolean }) {
		link?.connect(opts);
		screen.focus();
	}

	function ondata(data: string) {
		// Набранная буква приходит одним знаком; Enter, ответы xterm и вставка Ctrl не тратят.
		if (ctrl && /^\P{Cc}$/u.test(data)) {
			const code = withCtrl(data);
			if (code === null) return;
			ctrl = false;
			data = code;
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
		let text: string | null = null;
		try {
			text = await navigator.clipboard.readText();
		} catch {
			// По HTTP `navigator.clipboard` нет, по HTTPS чтение могут запретить: вставят в окне.
		}
		if (removed) return;
		// Пока браузер спрашивал разрешение, связь могла пропасть.
		if (text === null || phase !== 'connected') pasting = text ?? '';
		else sendPaste(text);
	}

	function sendPaste(text: string) {
		ctrl = false;
		screen.paste(text);
		closePaste();
	}

	function closePaste() {
		pasting = null;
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

<svelte:head><title>{m.m_terminal_page_title()}</title></svelte:head>

<svelte:window onbeforeunload={beforeUnload} />

<div
	class="terminal-page"
	bind:this={root}
	class:full={full && !narrow.current}
	data-theme="dark"
	style:--covered="{keyboard.covered}px"
	style:top="{keyboard.top}px"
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
		<TerminalScreen
			bind:this={screen}
			{fontSize}
			connected={phase === 'connected'}
			{ondata}
			onresize={(cols, rows) => link?.resize(cols, rows)}
		/>
		<TerminalNotice {phase} {reason} {kept} onconnect={connect} />
	</div>
	{#if narrow.current || coarse.current}
		<TerminalKeys {ctrl} onctrl={() => (ctrl = !ctrl)} {onkey} />
	{/if}
</div>

{#if asking}
	<SecretPrompt kind={asking.kind} ready={phase === 'connected'} onanswer={asking.answer} />
{/if}

{#if pasting !== null}
	<PastePrompt initial={pasting} ready={phase === 'connected'} onsend={sendPaste} onclose={closePaste} />
{/if}

{#if leaveTo}
	<LeavePrompt onleave={leaveTo} onstay={stay} />
{/if}

<style>
	/* Страница — всё, что ниже шапки и полосы переноса маршрутов, если та видна. */
	:global(.shell-content:has(> .main > .terminal-page)) {
		display: flex;
		flex-direction: column;
		box-sizing: border-box;
		height: 100dvh;
	}

	:global(.main:has(> .terminal-page)) {
		min-height: 0;
	}

	/* Всегда тёмная, цвета макета (B35): из этих же токенов берут цвет ui-компоненты внутри. */
	.terminal-page {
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
		flex: 1;
		min-height: 0;
		margin-bottom: var(--covered);
		background: var(--color-bg-primary);
		color: var(--color-text-primary);
		color-scheme: dark;
	}

	.terminal-page.full {
		position: fixed;
		inset: 0 0 auto;
		z-index: var(--z-full-overlay);
		height: calc(100dvh - var(--covered));
	}

	.body {
		position: relative;
		flex: 1;
		min-height: 0;
	}
</style>
