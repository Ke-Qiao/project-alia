'use client';

import { WrenchIcon } from 'lucide-react';

import { Diagnostics } from '@/components/alia/diagnostics';
import { FrameSection, RowList } from '@/components/alia/frame-section';
import { BackButton, PageColumn, PageHeader } from '@/components/alia/page';
import { DetailList, IconTile, ListRow } from '@/components/alia/rows';
import { StatusBadge } from '@/components/alia/status-badge';
import { EmptyState } from '@/components/alia/steps';
import { RequestError } from '@/components/request-error';
import { FramePanel } from '@/components/ui/frame';
import { Skeleton } from '@/components/ui/skeleton';
import { getTool, listTools } from '@/lib/api/generated';
import { useData } from '@/lib/data';

export function LiveToolsView({ name }: { name?: string }) {
  const catalog = useData(listTools, name ? null : {});
  const detail = useData(getTool, name ? { path: { name } } : null);
  const request = name ? detail : catalog;
  const item = detail.data;
  return (
    <PageColumn>
      <BackButton href={name ? '/capabilities/tools' : '/capabilities'} />
      <PageHeader description={name ? item?.description : '当前账号可以使用的工具。'} icon={item && <IconTile icon={WrenchIcon} size="lg" />} title={name ?? '工具'} />
      {request.error !== undefined && <RequestError error={request.error} onRetry={() => { void request.mutate(); }} retrying={request.isValidating} title="无法读取工具" />}
      {!request.data && !request.error && <Skeleton className="h-32" />}
      {!name && catalog.data && <FrameSection description={`共 ${catalog.data.length} 项`} title="当前可用">
        <FramePanel className="p-0">
          {catalog.data.length === 0 && <EmptyState compact title="没有可用的工具" />}
          <RowList>{catalog.data.map(tool => (
            <ListRow stackOnNarrow description={tool.description} href={`/capabilities/tools/${encodeURIComponent(tool.name)}`} icon={WrenchIcon} key={tool.name} title={tool.name} trailing={tool.require_confirmation && <StatusBadge tone="proposed">单次审批</StatusBadge>} />
          ))}</RowList>
        </FramePanel>
      </FrameSection>}
      {item && <FrameSection footer={<Diagnostics hint="工具标识符、注册来源与参数定义" items={[['工具', item.name], ['来源', item.source], ['参数', JSON.stringify(item.parameters, null, 2)]]} />} title="基本信息">
        <FramePanel className="p-4"><DetailList items={[
          { label: '类型', value: '工具' }, { label: '来源', value: item.source },
          { label: '所需角色', value: item.required_role ?? '无额外角色要求' },
          { label: '审批策略', value: item.require_confirmation ? '单次审批（每次执行前均需确认）' : '无需审批' }
        ]}
        /></FramePanel>
      </FrameSection>}
    </PageColumn>
  );
}

export { LiveServicesView } from '@/components/views/live-services-view';
