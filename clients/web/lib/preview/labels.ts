import type { MemoryCategory, PreviewState } from './data';

export const CATEGORY_LABELS: Record<MemoryCategory, string> = { core: '核心', preference: '偏好', relation: '关系', experience: '经历', habit: '习惯' };

export const MEMORY_MODE_LABELS: Record<PreviewState['memorySettings']['mode'], string> = { off: '关闭', manual: '仅手动指令', auto: '自动提炼' };
