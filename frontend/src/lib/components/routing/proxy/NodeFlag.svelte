<!-- Флаг узла; страна неизвестна — глобус. Шрифт 'Twemoji Country Flags' рисует флаг и на Windows. -->
<script lang="ts">
	import EntityIcon from '$lib/components/ui/EntityIcon.svelte';
	import { locale } from '$lib/i18n';
	import { countryName, flagEmoji } from './country';

	let { code, size = 28 }: { code: string | null; size?: number } = $props();

	const name = $derived(code ? countryName(code, locale.current) : '');
</script>

{#if code}
	<span class="flag" role="img" aria-label={name} title={name} style:width="{size}px" style:height="{size}px">{flagEmoji(code)}</span>
{:else}
	<EntityIcon name="globe" {size} />
{/if}

<style>
	.flag {
		display: inline-flex;
		flex: none;
		align-items: center;
		justify-content: center;
		overflow: hidden;
		font-size: 20px;
		line-height: 1;
	}
</style>
