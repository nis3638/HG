import { useCallback, useEffect, useRef, useState } from "react";
import { api, fmt } from "../api";
import type { Post, VideoCard, VideoCategory } from "../types";
import { useStore } from "../store";
import { Masonry, RowCard } from "../components/cards";
import { Empty, Img } from "../components/ui";
import { IBack, IChevR, IGrid, IRefresh, ITrophy } from "../icons";

/** 错误文案是否表示「频道已下架/内容已下线」 */
const isGoneError = (msg: string) =>
  msg.includes("410") || msg.includes("404") || msg.includes("内容已下线");

/** 频道清单/预览的缓存有效期：超过后切回分类页会重新探测一次 */
const STALE_MS = 30 * 60 * 1000;

/* ================= 分类总览 ================= */
export default function Category({ wide, active }: { wide: boolean; active: boolean }) {
  const { push } = useStore();
  /** null = 分类清单还没拿到 */
  const [cats, setCats] = useState<VideoCategory[] | null>(null);
  /** 分类清单整体加载失败 */
  const [listErr, setListErr] = useState<string | null>(null);
  /** 判定为空频道 / 已下架、不渲染的 route */
  const [hidden, setHidden] = useState<Set<string>>(new Set());
  const [rows, setRows] = useState<Record<string, VideoCard[]>>({});
  const [posts, setPosts] = useState<Post[]>([]);
  const [loading, setLoading] = useState<Record<string, boolean>>({});
  const [errors, setErrors] = useState<Record<string, string>>({});
  const mounted = useRef(false);
  const started = useRef(false);
  /** 上次拉频道清单的时间：切回分类页超过 30 分钟就重探，避免整场会话看到旧内容 */
  const loadedAt = useRef(0);
  const pending = useRef(new Set<string>());

  useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);

  const hide = useCallback((route: string) => {
    setHidden(m => (m.has(route) ? m : new Set(m).add(route)));
  }, []);

  /** 探测单个分类：有内容→入库；空或已下架→隐藏；其它错误→保留渲染并可重试。 */
  const probeOne = useCallback(async (route: string) => {
    if (pending.current.has(route)) return;
    pending.current.add(route);
    setLoading(m => ({ ...m, [route]: true }));
    setErrors(m => ({ ...m, [route]: "" }));
    try {
      const result = await api.category(route, 1, 8, "latest");
      if (!mounted.current) return;
      const items = result?.items || [];
      // 上游对已下架分类同样返回空列表，两种情况都不该占位展示
      if (items.length) setRows(m => ({ ...m, [route]: items }));
      else hide(route);
    } catch (error) {
      const msg = (error as Error).message || "加载失败";
      if (!mounted.current) return;
      if (isGoneError(msg)) hide(route);
      else setErrors(m => ({ ...m, [route]: msg }));
    } finally {
      pending.current.delete(route);
      if (mounted.current) setLoading(m => ({ ...m, [route]: false }));
    }
  }, [hide]);

  /** 吃瓜预览沿用原加载逻辑（不是频道）。 */
  const loadPosts = useCallback(async () => {
    if (pending.current.has("posts")) return;
    pending.current.add("posts");
    setLoading(m => ({ ...m, posts: true }));
    setErrors(m => ({ ...m, posts: "" }));
    try {
      const result = await api.posts(1, 8);
      if (mounted.current) setPosts(result?.items || []);
    } catch (error) {
      const msg = (error as Error).message || "加载失败";
      if (mounted.current) setErrors(m => ({ ...m, posts: msg }));
    } finally {
      pending.current.delete("posts");
      if (mounted.current) setLoading(m => ({ ...m, posts: false }));
    }
  }, []);

  /** 拉分类清单，然后逐个并发探测（各分类独立渲染，互不阻塞）。 */
  const loadChannels = useCallback(async () => {
    setListErr(null);
    let list: VideoCategory[] = [];
    try {
      const res = await api.categories();
      const items = Array.isArray(res?.items) ? res.items : [];
      list = items
        .filter((c): c is VideoCategory => !!c && typeof c.route === "string" && !!c.route && !!c.name)
        // sort 越大越靠前；sort 相同保持接口原顺序（稳定排序）
        .sort((a, b) => (Number(b.sort) || 0) - (Number(a.sort) || 0));
      if (!mounted.current) return;
      setCats(list);
    } catch (error) {
      if (mounted.current) {
        setCats([]);
        setListErr((error as Error).message || "分类加载失败");
      }
      return;
    }
    // 不 await：每个分类各自落结果，慢频道不拖累其它频道
    list.forEach(c => { void probeOne(c.route); });
  }, [probeOne]);

  useEffect(() => {
    // 首次打开分类才加载，避免启动时后台频道请求/封面与首页视频竞争网络。
    // 之后再切回分类：超过 STALE_MS 就重探一次，否则一次会话里永远看到同一批频道。
    if (!active) return;
    const stale = !started.current || Date.now() - loadedAt.current > STALE_MS;
    if (!stale) return;
    started.current = true;
    loadedAt.current = Date.now();
    void loadChannels();
    void loadPosts();
  }, [active, loadChannels, loadPosts]);

  const visible = (cats || []).filter(c => !hidden.has(c.route));

  return (
    <div className="absolute inset-0 bg-bg flex flex-col">
      <div className="shrink-0 px-4 pb-1" style={{ paddingTop: "calc(var(--sat, 0px) + 14px)" }}>
        <div className="flex items-end gap-2.5">
          <span className="text-[24px] font-bold text-on leading-none">分类</span>
          <span className="text-[11px] text-mut pb-0.5">{visible.length + 1} 个频道 · 每周持续上新</span>
        </div>
      </div>

      <div className="flex-1 scroll-y pb-24 pt-2">
        {/* 排行榜入口 */}
        <button onClick={() => push({ kind: "ranks" })}
          className="mx-4 mb-5 w-[calc(100%-2rem)] flex items-center gap-3 rounded-(--r-md) bg-s2 p-3.5 text-left pressable elev-1">
          <span className="w-10 h-10 rounded-(--r-sm) bg-pc text-on-pc flex items-center justify-center shrink-0"><ITrophy size={20} /></span>
          <span className="flex-1">
            <span className="block text-[14.5px] font-semibold text-on">排行榜</span>
            <span className="block text-[10.5px] text-mut mt-0.5">热播榜 · 推荐榜 · 潜力榜</span>
          </span>
          <IChevR size={16} className="text-mut" />
        </button>

        {/* 分类清单整体失败：一行可点重试，不整页崩 */}
        {listErr && (
          <button onClick={() => void loadChannels()}
            className="mx-4 mb-4 w-[calc(100%-2rem)] rounded-(--r-sm) bg-s2 p-3 text-left text-[11.5px] text-mut pressable">
            分类加载失败，点此重试
          </button>
        )}

        {/* 清单未到手时的轻占位，避免闪空 */}
        {!cats && !listErr && <div className="px-4 pb-4 text-[11.5px] text-dim">加载中…</div>}

        {visible.map((c, ci) => {
          const list = rows[c.route] || [];
          const isLoading = loading[c.route] !== false;
          return (
            <section key={c.route} aria-label={c.name} className="mb-5 a-rise" style={{ animationDelay: `${Math.min(ci * 50, 300)}ms` }}>
              <button onClick={() => push({ kind: "channel", cate: c.route, name: c.name })}
                className="w-full flex items-center gap-2.5 px-4 mb-2.5 text-left pressable group">
                <span className="w-[36px] h-[36px] rounded-(--r-sm) tonal flex items-center justify-center shrink-0 text-primary">
                  <IGrid size={19} strokeWidth={1.9} />
                </span>
                <span className="flex-1 min-w-0">
                  <span className="block text-[15.5px] font-semibold text-on leading-tight">{c.name}</span>
                  <span className="block text-[10.5px] text-mut mt-0.5 truncate">{isLoading ? "加载中…" : `共 ${list.length} 部`}</span>
                </span>
                <span className="flex items-center gap-0.5 text-[11.5px] text-mut group-hover:text-primary transition-colors">
                  全部<IChevR size={14} />
                </span>
              </button>
              <div className="scroll-x flex gap-2.5 px-4 snap-x">
                {list.map((v) => (
                  <RowCard key={v.id} v={v} onOpen={() => push({ kind: "feed", videoIds: list.map((x) => x.id), index: list.findIndex((x) => x.id === v.id), title: c.name })} />
                ))}
                {!list.length && <PreviewStatus name={c.name} loading={isLoading} error={errors[c.route]} onRetry={() => void probeOne(c.route)} />}
              </div>
            </section>
          );
        })}

        {/* 吃瓜 */}
        <section aria-label="黄果吃瓜" className="mb-5 a-rise">
          <button onClick={() => push({ kind: "posts" })}
            className="w-full flex items-center gap-2.5 px-4 mb-2.5 text-left pressable group">
            <span className="w-[36px] h-[36px] rounded-(--r-sm) tonal flex items-center justify-center shrink-0 text-primary">
              <IGrid size={19} strokeWidth={1.9} />
            </span>
            <span className="flex-1 min-w-0">
              <span className="block text-[15.5px] font-semibold text-on leading-tight">黄果吃瓜</span>
              <span className="block text-[10.5px] text-mut mt-0.5 truncate">圈内爆料 · 每日更新</span>
            </span>
            <span className="flex items-center gap-0.5 text-[11.5px] text-mut group-hover:text-primary transition-colors">
              全部<IChevR size={14} />
            </span>
          </button>
          <div className="scroll-x flex gap-2.5 px-4 snap-x">
            {posts.map((post) => (
              <button key={post.id} onClick={() => push({ kind: "post", id: post.id })}
                className="w-[104px] shrink-0 text-left snap-start pressable">
                <div className="relative w-full rounded-(--r-sm) overflow-hidden bg-s1 elev-1" style={{ paddingTop: "133%" }}>
                  <Img src={post.cover} />
                  <div className="absolute inset-x-0 bottom-0 h-1/2 bg-gradient-to-t from-black/75 to-transparent" />
                  <span className="absolute bottom-1.5 right-1.5 text-[9px] font-semibold text-white/90 tsh">{fmt(post.hot)}</span>
                </div>
                <div className="mt-1.5 text-[11.5px] font-medium text-on clamp-1 leading-tight">{post.title}</div>
              </button>
            ))}
            {!posts.length && <PreviewStatus name="黄果吃瓜" loading={loading.posts !== false} error={errors.posts} onRetry={() => void loadPosts()} />}
          </div>
        </section>

        <div className="px-4 text-center text-[10.5px] text-dim pt-1">— 已展示全部频道 —</div>
      </div>
      {wide && <div />}
    </div>
  );
}

function PreviewStatus({ name, loading, error, onRetry }: { name: string; loading: boolean; error?: string; onRetry: () => void }) {
  return <div className="h-[150px] flex flex-col justify-center items-start gap-2 text-[11.5px] text-dim px-1">
    <span>{loading ? "加载中…" : error || "暂无内容"}</span>
    {!loading && error && <button aria-label={`重试${name}`} onClick={onRetry} className="text-primary pressable">重试</button>}
  </div>;
}

/* ================= 频道详情页 ================= */
export function ChannelPage({ cate, name, onBack, wide }: { cate: string; name: string; onBack: () => void; wide: boolean }) {
  const { push } = useStore();
  const [sort, setSort] = useState<"最新" | "最热" | "高分">("最新");
  const [items, setItems] = useState<VideoCard[]>([]);
  const [page, setPage] = useState(0);
  const [pages, setPages] = useState(1);
  const [loading, setLoading] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  /** 首屏即判定为已下架（不再给重试按钮） */
  const [gone, setGone] = useState(false);
  const busy = useRef(false);
  const sentinel = useRef<HTMLDivElement>(null);
  /** 递增即整体重取第一页（换排序 / 手动刷新） */
  const [reloadKey, setReloadKey] = useState(0);

  /**
   * 「最新」= 让上游按更新时间排序（sort=latest）。
   * 实测：不带 sort 时上游返回固定顺序的老片首屏（ids=[12,117,2833,…]），
   * 只有 sort=latest 才会是 [17704,17703,17702,…]。也不要在本地按 id 排——
   * id 只能反映入库顺序，抓不到被更新的老片。
   */
  const apiSort = sort === "最新" ? "latest" : sort === "最热" ? "hot" : "score";

  const loadMore = async (reset = false) => {
    if (busy.current) return;
    if (!reset && page >= pages) return;
    busy.current = true;
    setLoading(true);
    try {
      const next = reset ? 1 : page + 1;
      const res = await api.category(cate, next, 20, apiSort);
      setItems((prev) => {
        const base = reset ? [] : prev;
        const seen = new Set(base.map((x) => x.id));
        return [...base, ...(res?.items || []).filter((x) => !seen.has(x.id))];
      });
      setPage(next);
      setPages(res?.pagination?.pages || next);
      setErr(null);
      if (reset) setGone(false);
    } catch (e) {
      const msg = (e as Error).message || "加载失败";
      // 首屏就 410 / 内容已下线 → 展示「该频道已下架」，无重试
      if ((reset || page === 0) && isGoneError(msg)) setGone(true);
      else setErr(msg);
    } finally {
      busy.current = false;
      setLoading(false);
    }
  };

  /* 切换排序 / 手动刷新：清空重取第一页 */
  useEffect(() => {
    setPage(0);
    setPages(1);
    void loadMore(true);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [sort, reloadKey]);

  useEffect(() => {
    const el = sentinel.current;
    if (!el) return;
    const io = new IntersectionObserver((es) => { if (es[0].isIntersecting) loadMore(); }, { rootMargin: "600px" });
    io.observe(el);
    return () => io.disconnect();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [page, pages]);

  const sorted = sort === "最新" ? items : [...items].sort((a, b) => {
    if (sort === "最热") return (b.hot || 0) - (a.hot || 0);
    return (b.score || 0) - (a.score || 0);
  });

  if (gone) {
    return (
      <div className="absolute inset-0 bg-bg flex flex-col">
        <div className="shrink-0 bg-s1" style={{ paddingTop: "var(--sat, 0px)" }}>
          <div className="px-3 pt-2 pb-3 flex items-center gap-2.5">
            <button onClick={onBack} className="w-10 h-10 rounded-full flex items-center justify-center text-on hover:bg-s3 pressable"><IBack size={20} /></button>
            <span className="w-[40px] h-[40px] rounded-(--r-sm) bg-pc text-on-pc flex items-center justify-center"><IGrid size={21} strokeWidth={1.9} /></span>
            <div className="flex-1 min-w-0">
              <div className="text-[17px] font-bold text-on leading-tight">{name}</div>
              <div className="text-[10.5px] text-mut">该频道已下架</div>
            </div>
          </div>
        </div>
        <div className="flex-1 scroll-y px-4 pt-3 pb-8">
          <Empty icon={<IGrid size={26} />} title="该频道已下架" sub="换个频道看看吧" />
        </div>
      </div>
    );
  }

  return (
    <div className="absolute inset-0 bg-bg flex flex-col">
      <div className="shrink-0 bg-s1" style={{ paddingTop: "var(--sat, 0px)" }}>
        <div className="px-3 pt-2 pb-3 flex items-center gap-2.5">
          <button onClick={onBack} className="w-10 h-10 rounded-full flex items-center justify-center text-on hover:bg-s3 pressable"><IBack size={20} /></button>
          <span className="w-[40px] h-[40px] rounded-(--r-sm) bg-pc text-on-pc flex items-center justify-center"><IGrid size={21} strokeWidth={1.9} /></span>
          <div className="flex-1 min-w-0">
            <div className="text-[17px] font-bold text-on leading-tight">{name}</div>
            <div className="text-[10.5px] text-mut">共 {items.length} 部 · 已加载 {page}/{Math.max(pages, 1)} 页</div>
          </div>
        </div>
        <div className="px-4 pb-3 flex items-center gap-2">
          {(["最新", "最热", "高分"] as const).map((s) => (
            <button key={s} onClick={() => setSort(s)}
              className={`px-4 h-8 rounded-(--r-ctl) text-[12px] font-semibold pressable ${sort === s ? "tonal text-on-sec" : "bg-s3 text-mut"}`}
              style={sort === s ? { background: "var(--p-sec)", color: "var(--p-primary)" } : undefined}>{s}</button>
          ))}
          <button onClick={() => setReloadKey((n) => n + 1)} disabled={loading}
            aria-label="刷新频道" className="ml-auto w-8 h-8 rounded-(--r-ctl) bg-s3 text-mut flex items-center justify-center pressable disabled:opacity-50">
            <IRefresh size={15} />
          </button>
        </div>
      </div>
      <div className="flex-1 scroll-y px-4 pt-3 pb-8">
        {sorted.length ? (
          <Masonry videos={sorted} wide={wide} onOpen={(v) => push({ kind: "feed", videoIds: sorted.map((x) => x.id), index: sorted.findIndex((x) => x.id === v.id), title: name })} />
        ) : err ? (
          <Empty icon={<IGrid size={26} />} title="加载失败" sub={err} action="重试" onAction={() => void loadMore(true)} />
        ) : (
          <div className="flex justify-center py-10"><div className="w-8 h-8 spinner" /></div>
        )}
        <div ref={sentinel} className="h-10" />
        {loading && <div className="flex justify-center py-3"><div className="w-6 h-6 spinner" /></div>}
        {!loading && page >= pages && sorted.length > 0 && (
          <div className="text-center text-[10.5px] text-dim py-3">— 已经到底啦 —</div>
        )}
      </div>
    </div>
  );
}
