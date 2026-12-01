import { useEffect, useMemo, useRef, useState } from "react";
import { api, fmt, cover as imageCover } from "../api";
import { handleArticleClick, sanitizeHtml } from "../html";
import type { Comment, CommentPage, DownloadItem, Episode } from "../types";
import { useStore } from "../store";
import { useDownloads } from "../downloads";
import { Avatar, Empty } from "./ui";
import { ICheck, IClose, IDownload, IHeart, ISendF } from "../icons";

/* ================= 选集 ================= */
/** 该集是否已被下载覆盖：只有排队中 / 下载中 / 已完成才算，
    失败和取消的集必须能再次入队，否则「全部下载」永远补不上。 */
export function isEpisodeCovered(item: DownloadItem | undefined): boolean {
  return !!item && (item.status === "queued" || item.status === "running" || item.status === "done");
}

/** 单集下载态小标记：排队 / 下载中 / 已存 / 失败，未下载返回 null（不占位） */
export function epDownloadBadge(item: DownloadItem | undefined) {
  if (!item) return null;
  if (item.status === "done") return { label: "已存", cls: "bg-mint text-canvas", title: "已下载完成" };
  if (item.status === "failed") return { label: "失败", cls: "bg-danger text-on-danger", title: item.error || "下载失败" };
  if (item.status === "queued") return { label: "排队", cls: "bg-on/25 text-on", title: "排队中" };
  if (item.status === "running") {
    const pct = item.total > 0
      ? Math.floor((item.received / item.total) * 100)
      : item.segments_total > 0
        ? Math.floor((item.segments_done / item.segments_total) * 100)
        : 0;
    return { label: `${Math.min(99, Math.max(0, pct))}%`, cls: "bg-primary text-on-primary", title: "下载中" };
  }
  return null; // canceled：当作没下过，允许重新入队
}

/** 多选模式下的勾选圈：已选填主色 + 对勾；已下载/排队中的用实心「已」区分，避免误导 */
function SelectDot({ selected, covered }: { selected: boolean; covered: boolean }) {
  if (selected) {
    return (
      <span className="pointer-events-none absolute left-1 top-1 w-[13px] h-[13px] rounded-full bg-primary text-on-primary flex items-center justify-center">
        <ICheck size={9} strokeWidth={3.4} />
      </span>
    );
  }
  if (covered) {
    return (
      <span title="已下载/已在队列，下载选中时会跳过"
        className="pointer-events-none absolute left-1 top-1 w-[13px] h-[13px] rounded-full bg-on/20 text-on/70 text-[7.5px] font-bold leading-[13px] text-center">
        已
      </span>
    );
  }
  return <span className="pointer-events-none absolute left-1 top-1 w-[13px] h-[13px] rounded-full border-[1.5px] border-on/35" />;
}

export function EpisodesPanel({ videoId, episodes, current, onPick, onClose, bare = false, onDownloadAll }: {
  videoId: number; episodes: Episode[]; current: number; onPick: (ep: number) => void; onClose: () => void;
  /** 嵌在双栏抽屉里时，隐藏自带的标题栏与底注 */
  bare?: boolean;
  /** 「全部下载」：由 Feed.tsx 注入批量入队逻辑（未注入则隐藏按钮） */
  onDownloadAll?: () => void;
}) {
  const [asc, setAsc] = useState(true);
  /** 多选模式：点集数只切换勾选，不切集播放 */
  const [selecting, setSelecting] = useState(false);
  const [picked, setPicked] = useState<Set<number>>(new Set());
  /** 批量入队进行中：主按钮置灰，避免连点重复提交 */
  const [busy, setBusy] = useState(false);
  const { byEp, start } = useDownloads();
  const { toast } = useStore();
  const list = asc ? episodes : [...episodes].reverse();
  // 整部剧是否已经全部有下载记录（用来把按钮文案切成「已下载」）
  const allQueued = episodes.length > 0 && episodes.every((e) => isEpisodeCovered(byEp[`${videoId}-${e.ep_num}`]));
  /* 全部下载：优先走 Feed 注入的实现（它能顺带做去重 / 提示）；
     没注入时自己兜底，行为一致，保证集数全的剧不丢入口 */
  const handleDownloadAll = onDownloadAll || (() => {
    if (!episodes.length) return;
    const todo = episodes.filter((e) => !isEpisodeCovered(byEp[`${videoId}-${e.ep_num}`])).map((e) => e.ep_num);
    if (!todo.length) { toast("全部剧集已下载", "info"); return; }
    const title = episodes[0]?.title || "";
    todo.forEach((ep) => { void start(videoId, ep, title); });
    toast(`已加入下载队列 ${todo.length} 集`, "ok");
  });

  /* ── 多选 ── */
  /** 当前剧集里真正还能入队的集数（已覆盖的不算，用来决定「全选」勾哪些） */
  const pendingEps = useMemo(
    () => episodes.filter((e) => !isEpisodeCovered(byEp[`${videoId}-${e.ep_num}`])).map((e) => e.ep_num),
    [episodes, byEp, videoId],
  );
  const pendingSet = useMemo(() => new Set(pendingEps), [pendingEps]);
  const pickedN = picked.size;
  /** 已选中且还能入队的数量 = 主按钮上的计数 */
  const pickedPending = useMemo(
    () => [...picked].filter((ep) => pendingSet.has(ep)).length,
    [picked, pendingSet],
  );

  const exitSelect = () => { setSelecting(false); setPicked(new Set()); };
  // 换剧（videoId 变化）时丢掉落板上的旧选择，避免把上一部的集数算进「已选」
  useEffect(() => { setSelecting(false); setPicked(new Set()); }, [videoId]);
  const toggleEp = (ep: number) => {
    setPicked((prev) => {
      const next = new Set(prev);
      if (next.has(ep)) next.delete(ep); else next.add(ep);
      return next;
    });
  };
  const selectAllPending = () => setPicked(new Set(pendingEps));

  /** 下载选中：逐个入队，已覆盖的跳过，单集失败不打断整批 */
  const downloadPicked = async () => {
    if (!pickedN || busy) return;
    const eps = episodes.filter((e) => picked.has(e.ep_num));
    const todo = eps.filter((e) => !isEpisodeCovered(byEp[`${videoId}-${e.ep_num}`])).map((e) => e.ep_num);
    if (!todo.length) {
      toast("所选剧集已全部下载", "info");
      exitSelect();
      return;
    }
    setBusy(true);
    let queued = 0;
    try {
      const title = episodes[0]?.title || "";
      for (const ep of todo) {
        if (await start(videoId, ep, title)) queued += 1;
        // start 成功会刷新列表 → byEp 变化，但本条队列是按入队前的快照取的，重复入队由 start 返回 false 兜住
      }
    } finally {
      setBusy(false);
    }
    toast(queued ? `已加入下载队列 ${queued} 集` : "加入下载队列失败", queued ? "ok" : "info");
    exitSelect();
  };

  const downloadBtn = (
    <button onClick={handleDownloadAll} className="shrink-0 flex items-center gap-1 text-[11px] text-primary pressable"
      aria-label="全部下载" title="把本剧所有剧集加入下载队列">
      <IDownload size={12} />{allQueued ? "全部已下载" : "全部下载"}
    </button>
  );
  /** 「选择」入口：普通模式下出现在两种标题栏 */
  const selectBtn = (
    <button onClick={() => setSelecting(true)} className="shrink-0 text-[11px] text-primary pressable"
      aria-label="多选下载" title="勾选多集一起下载">
      选择
    </button>
  );
  /** 多选模式的操作区：已选 N 集 + 全选/取消 + 下载选中 + 退出 */
  const selectBar = (
    <div className="flex items-center gap-2">
      <span className="text-[11px] text-on tabular-nums">已选 {pickedN} 集</span>
      <button onClick={selectAllPending} disabled={!pendingEps.length}
        className="shrink-0 text-[11px] text-primary pressable disabled:opacity-40 disabled:pointer-events-none">全选</button>
      <button onClick={() => setPicked(new Set())} disabled={!pickedN}
        className="shrink-0 text-[11px] text-mut pressable disabled:opacity-40 disabled:pointer-events-none">取消</button>
      <button onClick={exitSelect} className="shrink-0 text-[11px] text-mut pressable">退出选择</button>
      <button onClick={() => { void downloadPicked(); }} disabled={!pickedN || busy}
        className="shrink-0 flex items-center gap-1 h-7 px-2.5 rounded-(--r-ctl) bg-primary text-[11px] font-semibold text-on-primary pressable disabled:opacity-40 disabled:pointer-events-none">
        <IDownload size={12} />{busy ? "加入中…" : `下载选中 (${pickedPending})`}
      </button>
    </div>
  );

  return (
    <div className="flex flex-col h-full">
      {selecting ? (
        <div className={`shrink-0 flex items-center gap-2 px-4 ${bare ? "pb-2" : "h-12"}`}>
          {selectBar}
          {!bare && (
            <button onClick={onClose} aria-label="关闭" className="ml-auto w-7 h-7 rounded-full bg-s3 flex items-center justify-center text-mut pressable">
              <IClose size={13} />
            </button>
          )}
        </div>
      ) : bare ? (
        <div className="shrink-0 flex items-center gap-2 px-4 pb-2">
          <span className="text-[10.5px] text-mut">共 {episodes.length} 集</span>
          <button onClick={() => setAsc((v) => !v)} className="ml-auto text-[11px] text-primary pressable">{asc ? "倒序" : "正序"}</button>
          {selectBtn}
          {downloadBtn}
        </div>
      ) : (
        <div className="shrink-0 flex items-center gap-2 px-4 h-12">
          <span className="text-[13.5px] font-bold text-on">选集</span>
          <span className="text-[10.5px] text-mut">共 {episodes.length} 集</span>
          <button onClick={() => setAsc((v) => !v)} className="ml-auto text-[11px] text-primary pressable">{asc ? "倒序" : "正序"}</button>
          {selectBtn}
          {downloadBtn}
          <button onClick={onClose} aria-label="关闭" className="w-7 h-7 rounded-full bg-s3 flex items-center justify-center text-mut pressable">
            <IClose size={13} />
          </button>
        </div>
      )}
      <div className="flex-1 scroll-y px-4 pb-4">
        <div className="grid grid-cols-4 gap-2">
          {list.map((e) => {
            const item = byEp[`${videoId}-${e.ep_num}`];
            const b = epDownloadBadge(item);
            const covered = isEpisodeCovered(item);
            // 多选：点一下只切勾选；普通模式维持原行为（切集播放）
            const onClick = selecting ? () => toggleEp(e.ep_num) : () => onPick(e.ep_num);
            // 普通模式完全沿用原样式；多选模式：选中 → 主色描边，已覆盖 → 压暗 + 细边以示「勾了也会跳过」
            const cls = !selecting
              ? e.ep_num === current ? "bg-primary text-on-primary" : "bg-s3 text-on/80"
              : picked.has(e.ep_num)
                ? "bg-primary/25 text-primary ring-2 ring-primary"
                : covered
                  ? "bg-s3 text-on/45 ring-1 ring-on/15"
                  : "bg-s3 text-on/80 ring-1 ring-on/10";
            return (
              <button key={e.ep_num} onClick={onClick} aria-pressed={selecting ? picked.has(e.ep_num) : undefined}
                title={selecting && covered ? "已下载/已在队列，下载选中时会跳过" : undefined}
                className={`relative h-10 rounded-(--r-sm) text-[12px] font-semibold pressable ${cls}`}>
                {e.ep_num}
                {selecting && <SelectDot selected={picked.has(e.ep_num)} covered={covered} />}
                {b && (
                  <span className={`absolute -top-1 -right-1 min-w-[15px] h-[15px] px-[3px] rounded-full text-[8.5px] font-bold leading-[15px] text-center tabular-nums ${b.cls}`}
                    title={b.title}>
                    {b.label}
                  </span>
                )}
              </button>
            );
          })}
        </div>
        {!episodes.length && <div className="text-center text-[11.5px] text-dim py-8">暂无剧集</div>}
      </div>
      {!bare && <div className="shrink-0 px-4 py-2.5 text-[10.5px] text-dim bg-s2/60">
        {selecting ? `剧集 ID ${videoId} · 点选勾选，已下载/排队中的集会被跳过` : `剧集 ID ${videoId} · 点选即切换播放`}
      </div>}
    </div>
  );
}

/* ================= 评论 ================= */
export function CommentsPanel({ videoId, ep, total, kind = "video", onClose }: {
  videoId: number; ep: number; total: number; kind?: "video" | "post"; onClose: () => void;
}) {
  const { user, setLoginOpen, toast } = useStore();
  const [items, setItems] = useState<Comment[]>([]);
  const [page, setPage] = useState(0);
  const [pages, setPages] = useState(1);
  const [loading, setLoading] = useState(false);
  const [text, setText] = useState("");
  const [sending, setSending] = useState(false);
  const inputRef = useRef<HTMLInputElement>(null);

  const load = async (p: number) => {
    setLoading(true);
    try {
      const res: CommentPage | null = kind === "post"
        ? await api.postComments(videoId, p, 20)
        : await api.comments(videoId, ep, p, 20);
      setItems((prev) => {
        const base = p === 1 ? [] : prev;
        const seen = new Set(base.map((x) => x.id));
        return [...base, ...(res?.items || []).filter((x) => !seen.has(x.id))];
      });
      setPage(p);
      setPages(res?.pagination?.pages || 1);
    } catch {
      if (p === 1) setItems([]);
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => { load(1); /* eslint-disable-next-line */ }, [videoId, ep, kind]);

  const send = async () => {
    const t = text.trim();
    if (!t) return;
    if (!user) { setLoginOpen(true); return; }
    setSending(true);
    try {
      await api.commentSend(videoId, ep, t);
      setText("");
      toast("评论已提交，审核通过后展示", "ok");
      load(1);
    } catch (e) {
      toast((e as Error).message || "评论失败", "info");
    } finally {
      setSending(false);
    }
  };

  return (
    <div className="flex flex-col h-full">
      <div className="shrink-0 flex items-center gap-2 px-4 h-12">
        <span className="text-[13.5px] font-bold text-on">评论</span>
        <span className="text-[10.5px] text-mut">{fmt(total)} · 第 {ep} 集</span>
        <button onClick={onClose} aria-label="关闭" className="ml-auto w-7 h-7 rounded-full bg-s3 flex items-center justify-center text-mut pressable">
          <IClose size={13} />
        </button>
      </div>

      <div className="flex-1 scroll-y px-4">
        {items.length ? items.map((c) => (
          <div key={c.id} className="flex gap-2.5 py-3 border-b border-s3 last:border-0">
            <Avatar size={32} name={c.nickname} hue={(c.user_id * 37) % 360} />
            <div className="flex-1 min-w-0">
              <div className="flex items-center gap-1.5">
                <span className="text-[11.5px] font-semibold text-on/90">{c.nickname}</span>
                <span className="text-[10px] text-dim">{c.time}</span>
              </div>
              <p className="text-[12.5px] text-on/80 mt-1 leading-relaxed whitespace-pre-wrap">{c.text}</p>
              <div className="flex items-center gap-3 mt-1.5 text-[10.5px] text-dim">
                <span className="flex items-center gap-1"><IHeart size={11} />{c.like_count || 0}</span>
                {c.reply_count > 0 && <span>{c.reply_count} 条回复</span>}
              </div>
            </div>
          </div>
        )) : loading ? (
          <div className="flex justify-center py-10"><div className="w-7 h-7 spinner" /></div>
        ) : (
          <Empty icon={<IHeart size={22} />} title="还没有评论" sub="来抢第一个沙发" />
        )}
        {items.length > 0 && (
          <div className="flex justify-center py-4">
            {loading ? <div className="w-5 h-5 spinner" />
              : page < pages ? (
                <button onClick={() => load(page + 1)} className="px-4 h-8 rounded-(--r-ctl) bg-s3 text-[11.5px] text-on/80 pressable">查看更多</button>
              ) : <span className="text-[10.5px] text-dim">— 到底啦 —</span>}
          </div>
        )}
      </div>

      <form className="shrink-0 flex items-center gap-2 px-3 py-2.5 bg-s2/70" onSubmit={(e) => { e.preventDefault(); send(); }}>
        <Avatar size={30} name={user?.nickname || "我"} hue={322} />
        <input ref={inputRef} value={text} onChange={(e) => setText(e.target.value)}
          onFocus={() => { if (!user) setLoginOpen(true); }}
          placeholder={user ? "说点什么…" : "登录后参与评论"}
          className="flex-1 min-w-0 h-9 rounded-(--r-ctl) bg-s4 px-3.5 text-[12.5px] text-on placeholder-dim outline-none focus:bg-s3" />
        <button type="submit" disabled={!text.trim() || sending}
          className={`w-9 h-9 rounded-full flex items-center justify-center pressable ${text.trim() ? "brand-grad glow-neon" : "bg-s3 text-dim"}`}>
          {sending ? <span className="w-4 h-4 spinner" /> : <ISendF size={16} />}
        </button>
      </form>
    </div>
  );
}
/* ================= 图文正文（吃瓜） ================= */
export function ArticlePanel({ title, html, cover, hot, onClose }: {
  title: string; html: string; cover?: string; hot?: number; onClose: () => void;
}) {
  const { toast, strictSecurity } = useStore();
  const safeHtml = useMemo(() => sanitizeHtml(html), [html, strictSecurity]);
  const openSafeLink = (url: string) => {
    api.openUrl(url).catch(() => {
      navigator.clipboard?.writeText(url).then(() => toast("链接已复制", "ok")).catch(() => {});
    });
  };
  return (
    <div className="flex flex-col h-full">
      <div className="shrink-0 flex items-center gap-2 px-4 h-12">
        <span className="text-[13.5px] font-bold text-on">图文详情</span>
        {hot ? <span className="text-[10.5px] text-mut">{fmt(hot)} 热度</span> : null}
        <button onClick={onClose} aria-label="关闭" className="ml-auto w-7 h-7 rounded-full bg-s3 flex items-center justify-center text-mut pressable">
          <IClose size={13} />
        </button>
      </div>
      <div className="flex-1 scroll-y px-4 pb-6">
        {cover && <img src={imageCover(cover)} alt="" className="w-full rounded-(--r-md) mb-3 object-cover" />}
        <h2 className="text-[16px] font-bold text-on leading-snug">{title}</h2>
        <div className="article-body mt-3" onClick={(e) => handleArticleClick(e, openSafeLink)} dangerouslySetInnerHTML={{ __html: safeHtml }} />
        {!safeHtml && <p className="text-[12px] text-dim mt-4">这篇内容没有正文，可能只有图片或视频。</p>}
      </div>
    </div>
  );
}
