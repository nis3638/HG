import { useCallback, useEffect, useRef, useState } from "react";
import Feed from "../components/Feed";
import { api } from "../api";
import type { VideoCard } from "../types";
import { useStore } from "../store";
import { ISearch } from "../icons";
import { Empty } from "../components/ui";

/** 首屏取「最新」：上游 /api/home/latest 按入库时间排序；失败回落 /api/videos。 */
async function firstPage() {
  try {
    const latest = await api.homeLatest(1, 10);
    if (latest?.items?.length) return latest;
  } catch { /* 上游未开该接口时回落 */ }
  return api.feed(1, 10);
}

export default function Home({ active, bottomInset }: { active: boolean; bottomInset: number }) {
  const { toast } = useStore();
  const [items, setItems] = useState<VideoCard[]>([]);
  const [page, setPage] = useState(1);
  const [loading, setLoading] = useState(false);
  const [done, setDone] = useState(false);
  const [error, setError] = useState("");
  const loadingRef = useRef(false);
  /** 已经拉到过首屏（用来区分「首次打开」和「切回首页」） */
  const booted = useRef(false);
  const doneRef = useRef(done);
  doneRef.current = done;

  /** replace = true：整体重取首屏并把新片顶到最前（换一批 / 切回静默刷新）
   *  false：按分页追加 */
  const load = useCallback(async (p: number, replace = false) => {
    if (loadingRef.current) return;
    if (!replace && doneRef.current) return;
    loadingRef.current = true;
    setLoading(true);
    setError("");
    try {
      // 第 1 页永远走「最新」池；后续页用常规 feed，避免 latest 分页与 feed 分页错位
      const res = p === 1 ? await firstPage() : await api.feed(p, 10);
      const list = res?.items || [];
      setItems((prev) => {
        if (p === 1 && replace) {
          const seen = new Set(list.map((x) => x.id));
          return [...list, ...prev.filter((x) => !seen.has(x.id))];
        }
        const seen = new Set(prev.map((x) => x.id));
        return [...prev, ...list.filter((x) => !seen.has(x.id))];
      });
      setPage(p);
      setDone(!list.length || !!(res?.pagination && p >= res.pagination.pages));
      booted.current = true;
    } catch (e) {
      const message = (e as Error).message || "加载失败";
      setError(message);
      // 静默刷新失败不打扰用户（列表还在），只有首屏失败才提示
      if (!replace) toast(message, "info");
    } finally {
      loadingRef.current = false;
      setLoading(false);
    }
  }, [toast]);

  /* 首次打开：拉首屏 */
  useEffect(() => { void load(1); /* eslint-disable-next-line */ }, []);

  /* 切回首页（Tab 切换 / 从其它页返回）：静默重取一次首屏，把新片顶上来。
     首次挂载时 active 也是 true，这里靠 booted 跳过，避免与上面重复请求。 */
  useEffect(() => {
    if (!active || !booted.current) return;
    const timer = window.setTimeout(() => { void load(1, true); }, 400);
    return () => window.clearTimeout(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [active]);

  const ids = items.map((v) => v.id);

  return (
    <div className="absolute inset-0 bg-black">
      {items.length ? (
        <Feed videoIds={ids} mode="home" active={active} bottomInset={bottomInset}
          onRefresh={() => { void load(1, true); }}
          refreshDisabled={loading}
          onNearEnd={() => { if (!loading && !done) void load(page + 1); }} />
      ) : !loading && error ? (
        <div className="absolute inset-0 flex items-center justify-center bg-bg">
          <Empty icon={<ISearch size={26} />} title="首页加载失败" sub={error} action="重试" onAction={() => void load(1)} />
        </div>
      ) : !loading && done ? (
        <div className="absolute inset-0 flex items-center justify-center bg-bg"><Empty icon={<ISearch size={26} />} title="暂无视频" /></div>
      ) : (
        <div className="absolute inset-0 flex items-center justify-center"><div className="w-9 h-9 spinner" /></div>
      )}
    </div>
  );
}
