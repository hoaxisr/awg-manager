<script lang="ts">
	// Экран: xterm в постоянной тёмной теме макета (B35). О связи не знает.
	import '@xterm/xterm/css/xterm.css';
	import { onMount } from 'svelte';
	import { FitAddon } from '@xterm/addon-fit';
	import { SearchAddon } from '@xterm/addon-search';
	import { Terminal } from '@xterm/xterm';
	import { windowSize } from './protocol';

	interface Props {
		fontSize: number;
		/** Ввод доходит до оболочки. Иначе Tab — переход к кнопкам страницы, а не знак. */
		connected: boolean;
		ondata: (data: string) => void;
		onresize: (cols: number, rows: number) => void;
	}

	let { fontSize, connected, ondata, onresize }: Props = $props();

	const term = new Terminal({
		cursorBlink: true,
		theme: {
			background: '#14181d',
			foreground: '#d6dde4',
			cursor: '#d6dde4',
			cursorAccent: '#14181d',
			selectionBackground: '#2f4a5e',
			black: '#2b333c',
			red: '#e5686f',
			green: '#4cc38a',
			yellow: '#e2b84b',
			blue: '#4aa8e0',
			magenta: '#c58af0',
			cyan: '#4fc1c9',
			white: '#d6dde4',
			brightBlack: '#8b98a5',
			brightRed: '#f28f95',
			brightGreen: '#7ad7a9',
			brightYellow: '#efd07e',
			brightBlue: '#80c5ee',
			brightMagenta: '#d9aff6',
			brightCyan: '#83d7dd',
			brightWhite: '#ffffff',
		},
	});
	const fit = new FitAddon();
	const search = new SearchAddon();
	let el: HTMLDivElement;

	function layout() {
		const d = windowSize(fit.proposeDimensions());
		if (d) term.resize(d.cols, d.rows);
	}

	onMount(() => {
		const { fontFamily } = getComputedStyle(el);
		term.options.fontFamily = fontFamily;
		term.loadAddon(fit);
		term.loadAddon(search);
		term.open(el);
		term.attachCustomKeyEventHandler((e) => connected || e.key !== 'Tab');
		term.onData((data) => ondata(data));
		term.onResize(({ cols, rows }) => onresize(cols, rows));
		const observer = new ResizeObserver(layout);
		observer.observe(el);
		// До загрузки шрифта xterm мерит запасной; заново мерит только при смене значения.
		void document.fonts.load("14px 'IBM Plex Mono'").then(() => {
			term.options.fontFamily = 'monospace';
			term.options.fontFamily = fontFamily;
			layout();
		});
		return () => {
			observer.disconnect();
			term.dispose();
		};
	});

	$effect(() => {
		term.options.fontSize = fontSize;
		layout();
	});

	export function write(data: Uint8Array | string, done?: () => void) {
		term.write(data, done);
	}
	export function size() {
		return { cols: term.cols, rows: term.rows };
	}
	export function focus() {
		term.focus();
	}
	export function clear() {
		term.clear();
	}
	export function hasText(): boolean {
		const b = term.buffer.active;
		for (let i = 0; i < b.length; i++) if (b.getLine(i)?.translateToString().trim()) return true;
		return false;
	}
	/** Режим DECCKM: в нём стрелки шлют другие байты. */
	export function appCursor(): boolean {
		return term.modes.applicationCursorKeysMode;
	}
	/** Следующее совпадение; `false` — нет ни одного. */
	export function find(text: string): boolean {
		return search.findNext(text);
	}
	/** Вставка по правилам терминала: переводы строк и скобки режима 2004. Уходит через `ondata`. */
	export function paste(text: string) {
		term.paste(text);
	}
</script>

<div class="screen" bind:this={el}></div>

<style>
	.screen {
		position: absolute;
		/* Полоса прокрутки — у самого края. */
		inset: 10px 0 10px 12px;
		overflow: hidden;
		/* Слои xterm (до z-index 11) не выходят поверх меню и сообщений. */
		isolation: isolate;
		font-family: var(--font-mono);
	}
</style>
