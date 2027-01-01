<!-- Привязка прошла не для всех: кому роутер отказал и почему. -->
<script lang="ts">
	import Notice from '$lib/components/routing/Notice.svelte';
	import { m } from '$lib/i18n';
	import type { DeviceFailed, State } from './types';
	import { deviceTitle } from './words';

	let { failed, state }: { failed: DeviceFailed[]; state: State } = $props();
</script>

{#if failed.length > 0}
	<Notice tone="warn">
		{m.m_policies_devices_failed()}
		<ul>
			{#each failed as f (f.mac)}<li>{deviceTitle(state, f.mac)} — {f.message}</li>{/each}
		</ul>
	</Notice>
{/if}

<style>
	ul {
		margin: 4px 0 0;
		padding-left: 18px;
		list-style: disc;
		overflow-wrap: anywhere;
	}
</style>
