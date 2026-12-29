<!-- Иконка ndw-ui-kit (MIT, коммит 5a0b4b287a9a, лицензия — lib/styles/NDW-UI-KIT-LICENSE.txt).
     24 → *_L.svg, 16 → *_S.svg; цвет — currentColor. -->
<script lang="ts" module>
	import stat_L from './icons/ndw/stat_L.svg?raw';
	import stat_S from './icons/ndw/stat_S.svg?raw';
	import globe_L from './icons/ndw/globe_L.svg?raw';
	import globe_S from './icons/ndw/globe_S.svg?raw';
	import router_L from './icons/ndw/router_L.svg?raw';
	import router_S from './icons/ndw/router_S.svg?raw';
	import lan_L from './icons/ndw/lan_L.svg?raw';
	import lan_S from './icons/ndw/lan_S.svg?raw';
	import shield_L from './icons/ndw/shield_L.svg?raw';
	import shield_S from './icons/ndw/shield_S.svg?raw';
	import settings_L from './icons/ndw/settings_L.svg?raw';
	import settings_S from './icons/ndw/settings_S.svg?raw';
	import menu_burger_L from './icons/ndw/menu_burger_L.svg?raw';
	import menu_burger_S from './icons/ndw/menu_burger_S.svg?raw';
	import bell_on_L from './icons/ndw/bell_on_L.svg?raw';
	import bell_on_S from './icons/ndw/bell_on_S.svg?raw';
	import close_L from './icons/ndw/close_L.svg?raw';
	import close_S from './icons/ndw/close_S.svg?raw';
	import left_narrow_L from './icons/ndw/left_narrow_L.svg?raw';
	import left_narrow_S from './icons/ndw/left_narrow_S.svg?raw';
	import right_narrow_L from './icons/ndw/right_narrow_L.svg?raw';
	import right_narrow_S from './icons/ndw/right_narrow_S.svg?raw';
	import cli_L from './icons/ndw/cli_L.svg?raw';
	import cli_S from './icons/ndw/cli_S.svg?raw';
	import external_link_L from './icons/ndw/external_link_L.svg?raw';
	import external_link_S from './icons/ndw/external_link_S.svg?raw';
	import question_L from './icons/ndw/question_L.svg?raw';
	import question_S from './icons/ndw/question_S.svg?raw';
	import sign_out_L from './icons/ndw/sign_out_L.svg?raw';
	import sign_out_S from './icons/ndw/sign_out_S.svg?raw';

	export type NdwIconName = 'stat' | 'globe' | 'router' | 'lan' | 'shield' | 'settings' | 'menu_burger' | 'bell_on' | 'close' | 'left_narrow' | 'right_narrow' | 'cli' | 'external_link' | 'question' | 'sign_out';

	const ICONS: Record<NdwIconName, Record<16 | 24, string>> = {
		stat: { 24: stat_L, 16: stat_S },
		globe: { 24: globe_L, 16: globe_S },
		router: { 24: router_L, 16: router_S },
		lan: { 24: lan_L, 16: lan_S },
		shield: { 24: shield_L, 16: shield_S },
		settings: { 24: settings_L, 16: settings_S },
		menu_burger: { 24: menu_burger_L, 16: menu_burger_S },
		bell_on: { 24: bell_on_L, 16: bell_on_S },
		close: { 24: close_L, 16: close_S },
		left_narrow: { 24: left_narrow_L, 16: left_narrow_S },
		right_narrow: { 24: right_narrow_L, 16: right_narrow_S },
		cli: { 24: cli_L, 16: cli_S },
		external_link: { 24: external_link_L, 16: external_link_S },
		question: { 24: question_L, 16: question_S },
		sign_out: { 24: sign_out_L, 16: sign_out_S },
	};

	export const isNdwIcon = (name: string): name is NdwIconName => Object.hasOwn(ICONS, name);

	let instance = 0;
</script>

<script lang="ts">
	interface Props {
		name: NdwIconName;
		size?: 16 | 24;
		ariaHidden?: boolean;
	}

	let { name, size = 24, ariaHidden = true }: Props = $props();

	// id внутри svg (clipPath, <use href="#…">) уникальны на экземпляр: две одинаковые иконки на странице не делят ссылки.
	const suffix = `-ndw${++instance}`;
	const svg = $derived(
		ICONS[name][size].replace(/\bid="([^"]+)"/g, `id="$1${suffix}"`).replace(/(url\(#|href="#)([^")]+)/g, `$1$2${suffix}`),
	);
</script>

<span class="ndw-icon" style:--ndw-icon-size="{size}px" aria-hidden={ariaHidden}>{@html svg}</span>

<style>
	.ndw-icon {
		display: inline-flex;
		flex-shrink: 0;
		width: var(--ndw-icon-size);
		height: var(--ndw-icon-size);
	}

	.ndw-icon :global(svg) {
		width: 100%;
		height: 100%;
	}
</style>
