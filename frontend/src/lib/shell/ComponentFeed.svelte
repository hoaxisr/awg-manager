<!-- Вход `overview` бандла компонента: своего вида нет, данные уходят в `report` (MODULES.md §6). -->
<script lang="ts" generics="T">
	import { untrack } from 'svelte';
	import { page } from '$app/state';
	import { locale } from '$lib/i18n';
	import { modules } from '$lib/stores/modules';
	import { entryOf } from './entry';
	import { mountThirdParty, type Mounted, type ThirdPartyCtx } from './thirdParty';

	let { name, report }: { name: string; report: (view: T) => void } = $props();

	const row = $derived($modules.data?.find((r) => r.name === name));
	const entry = $derived(row && entryOf(row));
	let mounted: Mounted | undefined;

	type Overview = (target: HTMLElement, ctx: ThirdPartyCtx, report: (view: T) => void) => unknown;

	function show(entry: string) {
		return (target: HTMLElement) =>
			untrack(() => {
				const current = mountThirdParty(target, {
					name,
					base: '',
					entry,
					pick: ({ overview }) =>
						typeof overview === 'function' && ((el: HTMLElement, ctx: ThirdPartyCtx) => (overview as Overview)(el, ctx, report)),
					locale: locale.current,
					title: () => '',
					url: page.url,
					// Карточки просто нет; причина — в консоли.
					onfail: () => {},
					onheader: () => {},
					onunsaved: () => {},
					onask: () => Promise.resolve(false),
				});
				mounted = current;
				return () => current.unmount();
			});
	}

	$effect(() => {
		const next = locale.current;
		untrack(() => mounted?.translated(next));
	});
</script>

{#if entry}
	{#key entry}<div hidden data-module={name} {@attach show(entry)}></div>{/key}
{/if}
