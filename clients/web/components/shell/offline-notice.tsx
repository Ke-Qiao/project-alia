export function OfflineNotice() {
  return (
    <p className="shrink-0 bg-warning/10 px-3 py-2 text-center text-xs text-warning-foreground" role="status">
      浏览器已离线。显示的是上次读取的记录，恢复连接后再审批。
    </p>
  );
}
