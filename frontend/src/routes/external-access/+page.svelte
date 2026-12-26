<script lang="ts">
	import { onMount } from 'svelte';
	import { PageContainer, PageHeader } from '$lib/components/layout';
	import { AccessState, ExternalAccess } from '$lib/components/externalaccess';
	import { m } from '$lib/i18n';

	const access = new AccessState();

	onMount(() => access.start());
</script>

<PageContainer width="full">
	<PageHeader description={m.extaccess_desc()} />
	<ExternalAccess state={access} />
</PageContainer>
