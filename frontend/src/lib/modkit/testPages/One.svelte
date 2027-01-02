<!-- Страница для pages.test.ts: показывает свой адрес и говорит об уходе. -->
<script lang="ts" module>
	import type { BeforeNavigate } from '../navigation';

	export const hooks = { leave: (navigation: BeforeNavigate): void => void navigation, arrive: (): void => {} };
</script>

<script lang="ts">
	import { untrack } from 'svelte';
	import { afterNavigate, beforeNavigate } from '../navigation';
	import { page } from '../state.svelte';

	let { report }: { report?: (view: string) => void } = $props();
	untrack(() => report?.('one'));
	beforeNavigate((navigation) => hooks.leave(navigation));
	afterNavigate(() => hooks.arrive());
</script>

<p>one {page.params.id} {page.url.searchParams.get('tab')}</p>
