<script lang="ts">
	import { page } from '$app/stores';
	import { PolicyPage } from '$lib/modules/policies';

	const name = $derived($page.params.name ?? '');
</script>

{#key name}<PolicyPage {name} />{/key}
