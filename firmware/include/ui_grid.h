#pragma once
#include <algorithm>
#include "app_state.h"

// Main screen: summary bar plus one tinted card per agent session.
namespace GridScreen {
constexpr int BAR = 56;
inline String clockText();

// One figure in a card's usage text, like "ctx 64%" or "7d 1%". When the row
// runs out of room, the lowest `keep` goes first.
struct UsagePart { String text; uint16_t color; int keep; };
inline uint16_t usageColor(uint32_t percent) {
  return percent >= 95 ? Theme::ERROR_ : percent >= 80 ? Theme::WAITING : Theme::TEXT2;
}
// Two significant figures, so a repaint isn't forced by every small change.
inline String tokensText(uint32_t n) {
  char t[12];
  if (n >= 995000) snprintf(t, sizeof(t), "%.1fM", n / 1e6f);
  else if (n >= 100000) snprintf(t, sizeof(t), "%uk", unsigned((n + 5000) / 10000 * 10));
  else if (n >= 1000) snprintf(t, sizeof(t), "%uk", unsigned((n + 500) / 1000));
  else snprintf(t, sizeof(t), "%u", unsigned(n));
  return t;
}
// CPU in percent of one core, to about two significant figures so the
// screen doesn't repaint for every small change.
inline String cpuText(uint32_t percent) {
  uint32_t step = percent < 10 ? 1 : percent < 100 ? 5 : percent < 1000 ? 10 : 100;
  return String((percent + step / 2) / step * step) + "%";
}
inline String gibText(uint32_t mib);
// Memory or disk size, from MiB: "840M", "1.4G", "12G", "1.2T".
inline String sizeText(uint32_t mib) {
  char t[12];
  if (mib < 100) snprintf(t, sizeof(t), "%uM", unsigned(mib));
  else if (mib < 995) snprintf(t, sizeof(t), "%uM", unsigned((mib + 5) / 10 * 10));
  else if (mib < 1019904) return gibText(mib);
  else snprintf(t, sizeof(t), "%.1fT", mib / 1048576.f);
  return t;
}
inline String processesText(uint32_t n) { return String(n) + (n == 1 ? " process" : " processes"); }
inline uint16_t levelColor(uint8_t level) { return level >= 2 ? Theme::ERROR_ : level ? Theme::WAITING : Theme::TEXT2; }
inline std::vector<UsagePart> usageParts(const Agent &a) {
  std::vector<UsagePart> parts;
  if (a.limit) {
    uint32_t percent = uint64_t(a.used) * 100 / a.limit;
    parts.push_back({"ctx " + String(percent) + "%", usageColor(percent), 4});
  } else if (a.used) parts.push_back({"ctx " + tokensText(a.used), Theme::TEXT2, 4});
  for (int i = 0; i < a.limitCount; i++)
    parts.push_back({a.limits[i].label + " " + String(a.limits[i].percent) + "%", usageColor(a.limits[i].percent), 1});
  // An idle session's "cpu 0%" is just noise. A highlighted figure is the
  // last of these to give way.
  if (a.cpu > 0) parts.push_back({"cpu " + cpuText(a.cpu), levelColor(a.cpuLevel), 3});
  if (a.cpu >= 0 && a.mem) parts.push_back({"mem " + sizeText(a.mem), levelColor(a.memLevel), a.memLevel ? 3 : 2});
  if (a.disk >= 0) parts.push_back({"disk " + sizeText(a.disk), levelColor(a.diskLevel), a.diskLevel ? 3 : 0});
  return parts;
}
constexpr int USAGE_GAP = 12;
// The parts that fit in `width`, dropping the least important first.
inline std::vector<UsagePart> fitUsage(std::vector<UsagePart> parts, int width) {
  auto total = [&] {
    int w = 0;
    for (const UsagePart &p : parts) w += (w ? USAGE_GAP : 0) + canvas.textWidth(p.text, font_s16);
    return w;
  };
  while (!parts.empty() && total() > width) {
    auto least = std::min_element(parts.begin(), parts.end(), [](const UsagePart &x, const UsagePart &y) { return x.keep < y.keep; });
    parts.erase(least);
  }
  return parts;
}

// The computer's load as a 2x2 block: CPU over the 1-minute load average,
// free RAM over free disk space. Figures are rounded so they don't force a repaint
// every frame, and each column keeps its width as the numbers change.
struct SysCell { String label, value; uint16_t color; };
struct SysColumn { SysCell cells[2]; int labelW, width; };
inline String loadText(float v) {
  char t[12]; snprintf(t, sizeof(t), v < 9.95f ? "%.1f" : "%.0f", v);
  return t;
}
inline String gibText(uint32_t mib) {
  char t[12]; float g = mib / 1024.f; snprintf(t, sizeof(t), g < 9.95f ? "%.1fG" : "%.0fG", g);
  return t;
}
// Amber when less than `warn` percent is free, red below `alarm` percent.
inline uint16_t freeColor(uint32_t free, uint32_t total, uint32_t warn, uint32_t alarm) {
  uint64_t share = uint64_t(free) * 100;
  return share < uint64_t(total) * alarm ? Theme::ERROR_ : share < uint64_t(total) * warn ? Theme::WAITING : Theme::TEXT2;
}
// How urgent a figure is, by its color: what stays when room runs out.
inline int urgency(const SysCell &c) {
  return !c.label.length() ? -1 : c.color == Theme::ERROR_ ? 2 : c.color == Theme::WAITING ? 1 : 0;
}
constexpr int SYS_LABEL_GAP = 4, SYS_GAP = 12, SUMMARY_GAP = 28;
// Layouts to try, widest first. In full: CPU over load, RAM over free disk,
// and swap only while it runs low. When that doesn't fit, one column: CPU
// over whichever other figure is most urgent, load if none is.
inline std::vector<std::vector<SysColumn>> sysLayouts() {
  using namespace Theme;
  SysCell cpu, load, ram, swap, disk;
  // CPU in percent of one core, like each card's figure; its color still
  // follows how busy the whole computer is.
  int cores = max(1, sysLoad.cores);
  if (sysLoad.cpu >= 0) cpu = {"CPU", cpuText(uint32_t(sysLoad.cpu) * cores), usageColor(sysLoad.cpu)};
  if (sysLoad.hasLoad) {
    // More tasks waiting than there are CPUs to run them.
    float perCore = sysLoad.cores ? sysLoad.load[0] / sysLoad.cores : 0;
    load = {"load", loadText(sysLoad.load[0]), perCore >= 2 ? ERROR_ : perCore >= 1 ? WAITING : TEXT2};
  }
  if (sysLoad.memTotal) ram = {"RAM", gibText(sysLoad.memFree), freeColor(sysLoad.memFree, sysLoad.memTotal, 10, 5)};
  if (sysLoad.swapTotal) swap = {"swap", gibText(sysLoad.swapFree), freeColor(sysLoad.swapFree, sysLoad.swapTotal, 25, 10)};
  // The fullest disk the home folder or a session's folder is on.
  if (sysLoad.diskTotal) disk = {"disk", sizeText(sysLoad.diskFree), freeColor(sysLoad.diskFree, sysLoad.diskTotal, 10, 5)};

  // Each column reserves room for its longest label and widest value, so it
  // keeps its width as the figures change.
  String cpuWidest = String(cores * 100) + "%";
  auto column = [&](const SysCell &top, const SysCell &bottom, std::initializer_list<const char *> labels, std::initializer_list<const char *> widest) {
    SysColumn c{{top, bottom}, 0, 0};
    int valueW = 0;
    for (const char *l : labels) c.labelW = max(c.labelW, canvas.textWidth(l, font_s16));
    for (const char *w : widest) valueW = max(valueW, canvas.textWidth(w, font_s16));
    for (const SysCell &cell : c.cells) valueW = max(valueW, canvas.textWidth(cell.value, font_s16));
    c.labelW += SYS_LABEL_GAP;
    c.width = c.labelW + valueW;
    return c;
  };
  auto shown = [](const SysCell &a, const SysCell &b) { return a.label.length() || b.label.length(); };

  std::vector<std::vector<SysColumn>> layouts;
  std::vector<SysColumn> full;
  if (shown(cpu, load)) full.push_back(column(cpu, load, {"CPU", "load"}, {cpuWidest.c_str()}));
  if (shown(ram, disk)) full.push_back(column(ram, disk, {"RAM", "disk"}, {"999G"}));
  if (urgency(swap) > 0) {
    // Low swap gets its own column; without room for it, it takes load's place.
    std::vector<SysColumn> two;
    SysCell under = urgency(swap) >= urgency(load) ? swap : load;
    if (shown(cpu, under)) two.push_back(column(cpu, under, {"CPU", "load", "swap"}, {cpuWidest.c_str(), "9.9G"}));
    if (shown(ram, disk)) two.push_back(column(ram, disk, {"RAM", "disk"}, {"999G"}));
    full.push_back(column(swap, SysCell(), {"swap"}, {"9.9G"}));
    layouts.push_back(full);
    full = two;
  }
  if (!full.empty()) layouts.push_back(full);

  SysCell bottom = load;
  for (const SysCell *c : {&ram, &disk, &swap}) if (urgency(*c) > urgency(bottom)) bottom = *c;
  if (shown(cpu, bottom)) layouts.push_back({column(cpu, bottom, {"CPU", "load", "RAM", "disk", "swap"}, {cpuWidest.c_str(), "999G"})});
  return layouts;
}

inline void topBar() {
  using namespace Theme;
  canvas.logo(36, BAR / 2, 8);
  canvas.text(58, (BAR - font_s20.height) / 2, "agentlight", font_s20, TEXT);
  int brandRight = 58 + canvas.textWidth("agentlight", font_s20);

  // Local clock from the helper's time, plus the transport in use.
  String clock = clockText();
  int right = WIDTH - MARGIN - 8;
  canvas.textRight(right, (BAR - font_s20.height) / 2, clock, font_s20, TEXT);
  int iconX = right - canvas.textWidth(clock, font_s20) - 26;
  if (usingWifi) canvas.wifiIcon(iconX, BAR / 2 + 8, 16, TEXT2);
  else canvas.usbIcon(iconX, BAR / 2, 18, TEXT2);

  // Sleep control: tap to activate; during an alert, tap to go back to sleep.
  int sleepRight = iconX - 22, controlsLeft;
  if (power.alerting()) {
    int w = canvas.pillWidth("Sleep", font_s16, 32, false);
    canvas.pill(sleepRight - w, (BAR - 32) / 2, "Sleep", font_s16, BG, WAITING, 32);
    addHit(sleepRight - w - 8, 0, w + 16, BAR, ToggleSleep);
    controlsLeft = sleepRight - w - 8;
  } else {
    int cx = sleepRight - 18;
    if (power.active()) { canvas.fillCircle(cx, BAR / 2, 18, RAISED); canvas.moon(cx, BAR / 2, 10, DONE, RAISED); }
    else canvas.moon(cx, BAR / 2, 10, TEXT3, BG);
    addHit(cx - 28, 0, 56, BAR, ToggleSleep);
    controlsLeft = cx - 28;
  }

  // Status summary, centered: one colored dot + count per status present.
  const char *keys[] = {"waiting", "error", "working", "waiting_task", "idle"};
  const char *names[] = {"need you", "error", "working", "waiting task", "idle"};
  String labels[5]; uint16_t colors[5]; bool idle[5]; int n = 0, total = 0;
  for (int k = 0; k < 5; k++) {
    int count = 0;
    for (int i = 0; i < agentCount; i++) if (agents[i].status == keys[k]) count++;
    if (!count) continue;
    labels[n] = String(count) + " " + (k == 0 && count == 1 ? "needs you" : names[k]);
    colors[n] = statusStyle(keys[k]).color;
    idle[n] = k == 4;
    total += 16 + canvas.textWidth(labels[n], font_s16) + (n ? 28 : 0);
    n++;
  }
  int x = WIDTH / 2 - total / 2;

  // Computer load, left of the controls: the fullest layout the summary
  // leaves room for. The summary moves left only as far as it has to.
  for (const std::vector<SysColumn> &columns : sysLayouts()) {
    int width = 0;
    for (const SysColumn &c : columns) width += (width ? SYS_GAP : 0) + c.width;
    int sysLeft = controlsLeft - 16 - width;
    if (sysLeft - SUMMARY_GAP - total < brandRight + 28) continue;
    x = min(x, sysLeft - SUMMARY_GAP - total);
    for (const SysColumn &c : columns) {
      bool single = !c.cells[1].label.length();
      for (int row = 0; row < (single ? 1 : 2); row++) {
        const SysCell &cell = c.cells[row];
        int y = single ? (BAR - font_s16.height) / 2 : BAR / 2 - font_s16.height + row * font_s16.height;
        canvas.text(sysLeft, y, cell.label, font_s16, TEXT3);
        canvas.text(sysLeft + c.labelW, y, cell.value, font_s16, cell.color);
      }
      sysLeft += c.width + SYS_GAP;
    }
    break;
  }

  for (int i = 0; i < n; i++) {
    if (i) x += 28;
    int width = 16 + canvas.textWidth(labels[i], font_s16);
    if (idle[i]) {
      // Tap target for showing idle sessions; highlighted while they're shown.
      if (showIdle) canvas.fillRoundRect(x - 12, BAR / 2 - 15, width + 24, 30, 15, RAISED);
      addHit(x - 14, 0, width + 28, BAR, ToggleIdle);
    }
    canvas.fillCircle(x + 5, BAR / 2.f, 5, colors[i]);
    canvas.text(x + 16, (BAR - font_s16.height) / 2, labels[i], font_s16, idle[i] && showIdle ? TEXT : TEXT2);
    x += width;
  }
  canvas.fillRect(0, BAR, WIDTH, 1, DIVIDER);
}

inline void card(int index, int x, int y, int w, int h) {
  using namespace Theme;
  const Agent &a = agents[index];
  StatusStyle st = statusStyle(a.status);
  // Accent edge: only a narrow strip is painted twice, not the whole card.
  canvas.fillRoundRect(x, y, RADIUS * 2, h, RADIUS, st.color);
  canvas.fillRoundRect(x + 6, y, w - 6, h, RADIUS, st.tint);
  addHit(x, y, w, h, OpenAgent, index);

  bool compact = h < 200 || w < 340;
  int pad = compact ? 14 : 20, ix = x + 6 + pad, iw = w - 6 - 2 * pad, cy = y + pad;
  canvas.pill(ix, cy, st.label, font_s16, TEXT, st.pill, 28, st.color);
  canvas.textRight(x + w - pad, cy + (28 - font_s16.height) / 2, duration(elapsed(a.age)), font_s16, TEXT2);
  cy += 28 + (compact ? 8 : 14);

  // Footer, measured bottom-up: subagent pills, then the task bar.
  int bottom = y + h - pad;
  int footer = (a.childCount ? 40 : 0) + (a.tasksTotal ? 24 : 0);
  int subtitle = font_s16.height + 4;
  int room = bottom - footer - subtitle - cy;

  String title = a.activity.length() ? a.activity : a.name;
  const BitmapFont *fonts[] = {&font_s40, &font_s28, &font_s20};
  std::vector<String> lines; const BitmapFont *font = &font_s20;
  for (int i = compact ? 1 : 0; i < 3; i++) {
    int maxLines = max(1, min(2, room / fonts[i]->height));
    lines = canvas.wrap(title, *fonts[i], iw, maxLines);
    font = fonts[i];
    bool cut = !lines.empty() && lines.back().endsWith("...");
    if (int(lines.size()) * fonts[i]->height <= room && !cut) break;
  }
  for (auto &line : lines) { canvas.text(ix, cy, line, *font, TEXT); cy += font->height; }
  // Subtitle row: usage figures on the right; the project name gives way to
  // them, and they to the agent's kind.
  String kind = kindLabel(a.kind);
  int usageX = ix + iw;
  std::vector<UsagePart> usage = fitUsage(usageParts(a), iw - canvas.textWidth(kind, font_s16) - 26);
  for (int i = int(usage.size()) - 1; i >= 0; i--) {
    usageX -= canvas.textWidth(usage[i].text, font_s16);
    canvas.text(usageX, cy + 2, usage[i].text, font_s16, usage[i].color);
    usageX -= USAGE_GAP;
  }
  int nameRoom = usageX - 8 - ix - canvas.textWidth(kind, font_s16) - 18;
  dotted(ix, cy + 2, a.activity.length() && nameRoom >= 40 ? canvas.fit(a.name, font_s16, nameRoom) : "", kind, font_s16, TEXT2);

  int fy = bottom;
  if (a.childCount) {
    fy -= 32;
    int px = ix;
    uint16_t bg = mix(st.tint, BG, 120);
    for (int j = 0; j < a.childCount; j++) {
      const Child &c = a.children[j];
      int left = a.childCount - j;
      String more = "+" + String(left);
      int reserve = left > 1 ? canvas.pillWidth(more, font_s16, 32, false) + 8 : 0;
      String name = canvas.fit(c.name, font_s16, min(220, ix + iw - px - reserve - 40));
      int pw = canvas.pillWidth(name, font_s16, 32, true);
      if (px + pw > ix + iw - reserve || name == "...") {
        canvas.pill(px, fy, more, font_s16, TEXT2, bg, 32);
        break;
      }
      canvas.pill(px, fy, name, font_s16, TEXT, bg, 32, statusStyle(c.status).color);
      addHit(px - 4, fy - 6, pw + 8, 44, OpenChild, index, j);
      px += pw + 8;
    }
    fy -= 8;
  }
  uint16_t track = mix(st.tint, BG, 150);
  auto bar = [&](const String &label, float frac, uint16_t color) {
    fy -= 24;
    int lw = canvas.textWidth(label, font_s16);
    canvas.text(ix, fy, label, font_s16, TEXT2);
    canvas.progress(ix + lw + 12, fy + 7, iw - lw - 12, 6, frac, color, track);
  };
  if (a.tasksTotal) bar(String(a.tasksDone) + "/" + String(a.tasksTotal) + " tasks", float(a.tasksDone) / a.tasksTotal, st.color);
}

inline void emptyState() {
  using namespace Theme;
  canvas.logo(512, 240, 18);
  if (agentCount) {
    canvas.textCenter(512, 280, "All sessions are idle", font_s28, TEXT);
    canvas.textCenter(512, 326, "Tap the idle count above to show them.", font_s20, TEXT2);
    return;
  }
  canvas.textCenter(512, 280, "No active agent sessions", font_s28, TEXT);
  canvas.textCenter(512, 326, "Start Claude Code, Codex or OpenCode and it will appear here.", font_s20, TEXT2);
}

inline String clockText() {
  uint64_t local = hostTime + tzOffset + (millis() - receivedAt) / 1000;
  char clock[6]; snprintf(clock, sizeof(clock), "%02u:%02u", unsigned(local / 3600 % 24), unsigned(local / 60 % 60));
  return clock;
}
inline uint32_t key() {
  FrameKey k; k.add(1u);
  k.add(uint32_t(power.active())); k.add(uint32_t(power.alerting()));
  k.add(uint32_t(showIdle)); k.add(uint32_t(page)); k.add(uint32_t(agentCount)); k.add(uint32_t(moreAgents)); k.add(uint32_t(usingWifi)); k.add(clockText());
  for (int i = page * PAGE_SIZE; i < min(visibleAgents(), (page + 1) * PAGE_SIZE); i++) {
    const Agent &a = agents[i];
    k.add(a.status); k.add(a.activity); k.add(a.name); k.add(a.kind); k.add(duration(elapsed(a.age)));
    k.add(a.tasksDone); k.add(a.tasksTotal); for (const UsagePart &part : usageParts(a)) { k.add(part.text); k.add(uint32_t(part.color)); }
    for (int j = 0; j < a.childCount; j++) { k.add(a.children[j].name); k.add(a.children[j].status); }
  }
  for (int i = 0; i < agentCount; i++) k.add(agents[i].status);  // top bar counts
  for (const auto &layout : sysLayouts()) for (const SysColumn &c : layout) for (const SysCell &cell : c.cells) { k.add(cell.label); k.add(cell.value); k.add(uint32_t(cell.color)); }
  return k.h;
}

inline void draw() {
  using namespace Theme;
  canvas.fillScreen(BG);
  topBar();
  int pages = pageCount();
  if (page >= pages) page = 0;
  if (!visibleAgents()) { emptyState(); return; }

  int visible = min(PAGE_SIZE, visibleAgents() - page * PAGE_SIZE);
  int columns = visible <= 1 ? 1 : visible <= 4 ? 2 : 3;
  int rows = (visible + columns - 1) / columns;
  int top = BAR + MARGIN, bottom = HEIGHT - (pages > 1 ? 40 : MARGIN);
  int cardH = (bottom - top - (rows - 1) * GAP) / rows;
  for (int i = 0; i < visible; i++) {
    int row = i / columns, inRow = min(columns, visible - row * columns);
    int cardW = (WIDTH - 2 * MARGIN - (inRow - 1) * GAP) / inRow;
    card(page * PAGE_SIZE + i, MARGIN + (i % columns) * (cardW + GAP), top + row * (cardH + GAP), cardW, cardH);
  }
  if (pages > 1) {
    int dotsW = (pages - 1) * 20 + 28, x = WIDTH / 2 - dotsW / 2, y = HEIGHT - 20;
    for (int p = 0; p < pages; p++) {
      if (p == page) { canvas.fillRoundRect(x, y - 4, 28, 8, 4, TEXT); x += 40; }
      else { canvas.fillCircle(x + 4, y, 4, TEXT3); x += 20; }
    }
    if (moreAgents) canvas.textRight(WIDTH - MARGIN - 8, HEIGHT - 31, "+" + String(moreAgents) + " more", font_s16, TEXT3);
    addHit(0, HEIGHT - 40, WIDTH / 2, 40, PrevPage);
    addHit(WIDTH / 2, HEIGHT - 40, WIDTH / 2, 40, NextPage);
  }
}
}
