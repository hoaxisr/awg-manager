import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import '@testing-library/jest-dom/vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import type { ConntrackConnection, IpInspectResult } from '$lib/types';
import type { FircGroup } from '$lib/types/firc';

const { connectionOptions,saveConnectionRule,
	inspectIpMock,
	fircGetStatusMock,
	fircGetGroupsMock,
	fircAddGroupRuleMock,
} = vi.hoisted(() => ({
	connectionOptions:vi.fn(),saveConnectionRule:vi.fn(),
 inspectIpMock: vi.fn<(ip: string) => Promise<IpInspectResult>>(),
	fircGetStatusMock: vi.fn(),
	fircGetGroupsMock: vi.fn<() => Promise<FircGroup[]>>(),
	fircAddGroupRuleMock: vi.fn(),
}));

vi.mock('$lib/api/client', () => ({
	api: {
		connectionOptions,saveConnectionRule,inspectIp: inspectIpMock,
 explainConnection:async(flowId:string)=>({flowId,status:"snapshot",steps:[]}),
 flowGroups:fircGetGroupsMock,addFlowGroup:fircAddGroupRuleMock,
		fircGetStatus: fircGetStatusMock,
		fircGetGroups: fircGetGroupsMock,
		fircAddGroupRule: fircAddGroupRuleMock,
	},
}));

import IpInspectSection, { clearIpInspectCache } from './IpInspectSection.svelte';
import QuickAddRouteModal from './QuickAddRouteModal.svelte';
import ConnectionDetailsPanel from '../connections/ConnectionDetailsPanel.svelte';

describe('IpInspectSection', () => {
	beforeEach(() => {
		vi.resetAllMocks();
		clearIpInspectCache();
	});

	afterEach(() => {
		cleanup();
	});

	it('inspects public IP, caches by IP, renders PTR/ASN/Prefix/links, and notifies quick-add', async () => {
		inspectIpMock.mockResolvedValueOnce({
			ip: '1.1.1.1',
			family: 'ipv4',
			scope: 'public',
			ptr: 'one.one.one.one',
			asn: 13335,
			prefix: '1.1.1.0/24',
			country: 'AU',
			organization: 'CLOUDFLARENET, US',
		});
		const onOpenQuickAdd = vi.fn();

		const view = render(IpInspectSection, {
			props: { ip: '1.1.1.1', domain: 'api.cloudflare.com', onOpenQuickAdd },
		});

		await waitFor(() => expect(screen.getByText('AS13335')).toBeInTheDocument());
		expect(screen.getByText('CLOUDFLARENET, US')).toBeInTheDocument();
		expect(screen.getByText('1.1.1.0/24')).toBeInTheDocument();
		expect(screen.getByText('one.one.one.one')).toBeInTheDocument();
		expect(screen.getByRole('link', { name: /BGP\.Tools/i })).toHaveAttribute(
			'href',
			'https://bgp.tools/prefix/1.1.1.1',
		);
		expect(screen.getByRole('link', { name: /WHOIS/i })).toHaveAttribute(
			'href',
			'https://who.is/whois/cloudflare.com',
		);

		await fireEvent.click(
			screen.getByRole('button', { name: m.ip_inspect_quick_add_btn().replace(/^\+\s*/, '') }),
		);
		expect(onOpenQuickAdd).toHaveBeenCalledWith({
			ip: '1.1.1.1',
			domain: 'api.cloudflare.com',
			prefix: '1.1.1.0/24',
		});

		// Cache hit when remounting / switching back.
		inspectIpMock.mockResolvedValueOnce({
			ip: '198.18.0.5',
			family: 'ipv4',
			scope: 'benchmark',
		});
		await view.rerender({ ip: '198.18.0.5', domain: '' });
		await waitFor(() =>
			expect(screen.getByText(m.ip_inspect_scope_benchmark())).toBeInTheDocument(),
		);
		await view.rerender({ ip: '1.1.1.1', domain: 'api.cloudflare.com', onOpenQuickAdd });
		await waitFor(() => expect(screen.getByText('AS13335')).toBeInTheDocument());
		expect(inspectIpMock).toHaveBeenCalledTimes(2);
	});
});

describe('QuickAddRouteModal', () => {
	beforeEach(() => {
		vi.resetAllMocks();
	});

	afterEach(() => {
		cleanup();
	});

	it('adds root domain to a FIRC group and detects duplicates', async () => {
		const groups: FircGroup[] = [
			{
				id: 'g-ai',
				name: 'AI Services',
				interface: 'tunvless0',
				enable: true,
				devices: { allow: [], deny: [] },
				rules: [{ id: 'existing-1', type: 'namespace', rule: 'openai.com', enable: true }],
			},
		];
		fircGetStatusMock.mockResolvedValue({ state: 'ready' });
		fircGetGroupsMock.mockResolvedValue(groups);
		fircAddGroupRuleMock.mockResolvedValue(undefined);

		const onadded = vi.fn();
		const onclose = vi.fn();
		const view = render(QuickAddRouteModal, {
			props: {
				open: true,
				ip: '104.18.32.7',
				domain: 'api.anthropic.com',
				prefix: '104.18.32.0/20',
				onclose,
				onadded,
			},
		});

		await waitFor(() =>
			expect(screen.getByRole('button', { name: m.ip_inspect_quick_add_submit() })).toBeEnabled(),
		);
		await fireEvent.click(screen.getByRole('button', { name: m.ip_inspect_quick_add_submit() }));

		await waitFor(() => expect(fircAddGroupRuleMock).toHaveBeenCalledTimes(1));
		expect(fircAddGroupRuleMock).toHaveBeenCalledWith('g-ai', { type: 'namespace', rule: 'anthropic.com', enable: true });
		expect(onadded).toHaveBeenCalledWith('AI Services', 'anthropic.com');

		// Duplicate attempt closes cleanly without calling save.
		fircGetGroupsMock.mockResolvedValue([
			{ ...groups[0], rules: [{ id: 'r2', type: 'namespace', rule: 'anthropic.com', enable: true }, ...groups[0].rules] },
		]);
		await view.rerender({
			open: false,
			ip: '104.18.32.7',
			domain: 'api.anthropic.com',
			prefix: '104.18.32.0/20',
			onclose,
			onadded,
		});
		await view.rerender({
			open: true,
			ip: '104.18.32.7',
			domain: 'chat.anthropic.com',
			prefix: '104.18.32.0/20',
			onclose,
			onadded,
		});
		await waitFor(() =>
			expect(screen.getByRole('button', { name: m.ip_inspect_quick_add_submit() })).toBeEnabled(),
		);
		await fireEvent.click(screen.getByRole('button', { name: m.ip_inspect_quick_add_submit() }));
		await waitFor(() => expect(onclose).toHaveBeenCalledTimes(2));
		expect(fircAddGroupRuleMock).toHaveBeenCalledTimes(1);
	});
});

describe('ConnectionDetailsPanel IP inspector integration', () => {
	beforeEach(() => {
		vi.resetAllMocks();
		clearIpInspectCache();
	});

	afterEach(() => {
		cleanup();
	});

	it('passes the raw FakeIP profile and requires confirmation for a domain-only write',async()=>{
 connectionOptions.mockResolvedValue({mode:'fakeip-tun',revision:'r1',rules:[],first:3,end:3,outbounds:['direct']});
 saveConnectionRule.mockResolvedValue(true);
 const conn:ConntrackConnection={
 flowId:'current',protocol:'tcp',src:'192.168.1.50',srcPort:44333,dst:'198.18.0.5',dstPort:443,engine:'singbox',mode:'fakeip',
 fakeIp:'198.18.0.5',domain:'example.org',state:'ESTABLISHED',packets:2,bytes:40,bytesIn:10,bytesOut:30,
 ttl:80,routeClass:'singbox',interface:'opkgtun0',tunnelId:'',tunnelName:'',clientMac:'',clientName:''
 };
 render(ConnectionDetailsPanel,{props:{conn,onClose:vi.fn(),onKill:vi.fn(),onFilterClient:vi.fn(),
 routing:{active:'singbox',configured:'singbox',state:'active',mode:'fakeip-tun',clash:'available',firc:false,singbox:true,selection:false}}});
 await fireEvent.click(await screen.findByText(m.ce_add()+' · Sing-box'));
 await screen.findByText(m.ce_new());
 expect(inspectIpMock).not.toHaveBeenCalled();
 const [target,dest]=screen.getAllByRole('combobox');
 expect(target).toHaveValue('domain');
 expect(Array.from(target.querySelectorAll('option'),o=>o.value)).toEqual(['domain','suffix']);
 await fireEvent.change(dest,{target:{value:'new'}});
 await fireEvent.change(screen.getAllByRole('combobox')[2],{target:{value:'direct'}});
 const submit=screen.getByRole('button',{name:m.ip_inspect_quick_add_submit()});
 expect(submit).toBeDisabled();
 await fireEvent.click(screen.getByRole('checkbox'));
 await fireEvent.click(submit);
 expect(saveConnectionRule).toHaveBeenCalledWith({flowId:'current',mode:'fakeip-tun',confirmed:true,revision:'r1',index:3,kind:'domain',value:'example.org',outbound:'direct',insert:true});
 });
 it('renders IP family badge, snipped FQDN, and triggers IP inspection', async () => {
		inspectIpMock.mockResolvedValueOnce({
			ip: '1.1.1.1',
			family: 'ipv4',
			scope: 'public',
			asn: 13335,
			prefix: '1.1.1.0/24',
			organization: 'CLOUDFLARENET, US',
		});

		const conn: ConntrackConnection = {
			protocol: 'tcp',
			src: '192.168.1.50',
			dst: '1.1.1.1',
			srcPort: 54321,
			dstPort: 443,
			state: 'ESTABLISHED',
			packets: 12,
			bytes: 4096,
			bytesIn: 3072,
			bytesOut: 1024,
			ttl: 120,
			flowId:'current',routeClass: 'tunnel',
			interface: 'nwg0',
			tunnelId: 'tun0',
			tunnelName: 'WG Home',
			clientMac: 'aa:bb:cc:dd:ee:ff',
			clientName: 'Laptop',
		};

		render(ConnectionDetailsPanel, {
 props: {
 routing:{active:'firc',configured:'firc',state:'active',mode:'',clash:'',firc:true,singbox:false,selection:false},
				conn,
				onClose: vi.fn(),
				onKill: vi.fn(),
				onFilterClient: vi.fn(),
			},
		});

		expect((await screen.findAllByText('IPv4')).length).toBeGreaterThanOrEqual(1);
		await waitFor(() => expect(screen.getByText('AS13335')).toBeInTheDocument());
		expect(screen.getByText('1.1.1.0/24')).toBeInTheDocument();
		fircGetStatusMock.mockResolvedValue({ state: 'ready',selected:true,running:true });
		const group = { id: 'net', revision:'ver',name: 'Networks', interface: ['wg0'], enable: true, devices: { allow: [], deny: [] }, rules: [] };
		fircGetGroupsMock.mockResolvedValue([{ ...group, id: 'dns', interface: 'dns' }, group]);
		fircAddGroupRuleMock.mockResolvedValue(undefined);
		await fireEvent.click(screen.getByText(m.ce_add()));
		const submit = await screen.findByRole('button', { name: m.ip_inspect_quick_add_submit() });
		await waitFor(()=>expect(screen.getAllByRole('combobox')).toHaveLength(2));
 const [scope,dest]=screen.getAllByRole('combobox');
 expect(scope).toHaveValue('host');
 expect(submit).toBeDisabled();
 expect(dest.querySelector('option[value="dns"]')).toBeNull();
 await fireEvent.change(scope,{target:{value:'prefix'}});
 await fireEvent.change(dest,{target:{value:'net'}});
 await waitFor(()=>expect(submit).toBeEnabled());
		expect(screen.getByText(m.co_cidr())).toBeTruthy();
		expect(fircAddGroupRuleMock).not.toHaveBeenCalled();
		await fireEvent.click(submit);
		await waitFor(() => expect(fircAddGroupRuleMock).toHaveBeenCalledWith({flowId:'current',group:'net',revision:'ver',kind:'cidr',value:'1.1.1.0/24',confirmed:false,
		}));
	});
});
