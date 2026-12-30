All that the view of a plugin can draw. It shows the state of the plugin in a pane, in any design,
and Kea draws it. The steps, and how to look at it: "$KEA_BIN" guide plugin. What background.ts keeps:
"$KEA_BIN" guide background.

It needs "view": "view.tsx" in plugin.json, and that file:
  import { call, Button, Item, List, Row, Section, Space, Text } from "@kea/view";
  let all = false;                     // what the view remembers by itself
  export const save = () => ({ all }); // goes to 'restore' of the next version. Both can be missing
  export const restore = (old: { all: boolean }) => { all = old.all; };
  export function render(state: { pulls: { number: number; title: string }[] } | null) {
    const pulls = state?.pulls ?? [];
    return <>
      <Row><Text strong>{pulls.length} open</Text><Space />
        <Button onPress={() => { all = !all; }}>{all ? "Fewer" : "All"}</Button></Row>
      <Section title="Pull requests"><List>
        {(all ? pulls : pulls.slice(0, 5)).map((pull) =>
          <Item key={pull.number} onPress={() => call("show", { number: pull.number })}>
            <Text color="quiet">#{pull.number}</Text><Text>{pull.title}</Text></Item>)}
      </List></Section></>;
  }
- 'state' is what state.get() gives in background.ts: null before the first change. 'render' runs
  again after each state.change and each press. So background.ts reads and works, and the view shows.
  render(state, memory): the second one is memory.get(), for what must never be on the disk. It is null
  too in a pane on another computer. Do not change it in the view.
- For all projects at once, plugin.json can make the view a page of the window too, in the place of the Board:
  "page": { "title": "Pull requests", "icon": "pull-request" }. The icon is one of pull-request, branch, list,
  chart, clock, inbox, star, globe, box, plugin. Kea draws the head with the title. Look at it in a pane.
  When background.ts says 'accounts', put one <Accounts /> beside the button that acts: Kea draws the name of the
  account there, and the way to the others. Without it, the name stands in the head. Draw no switch yourself.
- A view has no timer. "fresh": { "command": "look", "every": 60 } in plugin.json runs that command when
  somebody opens the view, and each 60 seconds while they look at it. It takes no argument.
- call("show", { number }), or call("clear"), runs a command of this plugin, only in an onPress. It
  gives nothing back: let the command change the state. When the command throws, the pane shows why.
  Only the person presses, so try the same commands in your shell.
- copy("git switch tax"), from "@kea/view", puts a text into the clipboard, only in an onPress. A view
  cannot read the clipboard.
- Did the person say how it should look? Then build that, with the elements in lower case, which are
  below: A FREE DESIGN. No wish? Then use only Kea's parts. Both can be in one view.
- Kea's parts begin with a capital, have the look of Kea, and take only this: <Text color strong>,
  <Row>, <Space>, <Section title>, <List>, <Item key onPress>, <Button onPress main>,
  <Field name placeholder onEnter>, <TextArea name placeholder onSubmit>, and <Markdown>. A color is quiet, active, done, warning, or failed. 'main' is for the
  one button that one mostly wants. <Space> puts what comes after it at the right end. A <Button> is
  not in an <Item>: Enter presses the item. {open && <Text>…</Text>} works.
- <Field name="who" /> is for one line of text. field("who") gives what is in it, and
  setField("who", "") changes it, both from "@kea/view". 'render' runs again after each letter.
- <TextArea name="review" onSubmit={() => call("send", { text: field("review") })} /> is for a longer
  text. It grows from 3 to 12 lines, then scrolls. With autoFocus it takes the keys when it comes, such
  as after a press on a line, if the pane has them and nobody writes. Enter makes a new line, and Ctrl+Enter (Cmd+Enter on
  a Mac) is onSubmit. It takes 20,000 characters. All arguments of a call have 64 KB together.
- <Markdown>{pull.body}</Markdown> draws a text as Markdown: headings, lists, tasks, links, quotes,
  tables, and code with colors. It is safe for a text of a stranger: a picture shows only its words,
  HTML shows as text, and only http and https links open, by a press. One has 20,000 letters at most.
- <Diff> shows a patch, with many files: A PATCH, below.
- <Head>, <Menu>, <Card>, and <Key> are below: A HEAD, KEYS, AND WHAT OPENS AT A BUTTON.
- Keys and scrolling work by themselves. There is no HTML, no CSS, no hooks, and no import but
  "@kea/view". A function of yours can be an element: <Pull {...pull} />.
- The view has no files, network, timers, or async. A draw has 50 ms and 5,000 elements.
- 'plugin load' draws it first, with null and with the state of now. When that fails, the error has
  the line, and the panes go on with the version before.

A HEAD, KEYS, AND WHAT OPENS AT A BUTTON. All come from "@kea/view", also 'close':

  <Head onBack={() => { shown = null; }}><Text strong>{pull.title}</Text><Space />
    <Button shortcut="r" opens="review">Review</Button></Head>
  <Menu name="repos" filter="Find a repository" many>{repos.map((repo) =>
    <Item key={repo} ticked={chosen.has(repo)} onPress={() => turn(repo)}><Text>{repo}</Text></Item>)}</Menu>
  <Card name="review"><Field name="words" placeholder="Your review" />
    <Button main onPress={() => { call("review", { text: field("words") }); close(); }}>Submit</Button></Card>
- <Head> stays above what scrolls: in the bar of a page in the place of icon and title, or in the first row of a
  pane. It is in no other element. <Head scrolled> takes its place while one is scrolled. 'onBack' draws the way
  back, and Escape and q do it too: leave it out where there is no way back, else nobody can close the page so.
- opens="review", in the place of onPress, opens the <Menu> or <Card> with that name at this part. Escape and a
  click beside it close it. Keep no variable for it. What stands in one cannot open another one.
- <Menu> has <Item>, also in a <Section> or a <List>. An item closes it, but not with 'many'. 'filter' gives it a
  field to search in. <Item> takes 'ticked' everywhere (true: a tick, false: its empty room), and 'sign', an
  icon: one of those for a page, or agent, plus.
- <Card> has any parts, and stays until close(), only in an onPress. A field that is first, or a
  <TextArea autoFocus>, gets the keys at once.
- shortcut="r" on what one can press, or on a <Field>, is a key that does the same as a click. <Key name="v"
  onPress={…} /> is one with nothing to see. One character, and not j, k, q, g, G, or Space. The keys of the
  person go first. No such key works while one types. <Key name="Escape" onPress={…} /> is the way back, for
  Escape and q, when you draw it yourself and not in a <Head>. Leave it out too where there is no way back.

A FREE DESIGN, for what the person describes. Elements in lower case are Rune's:

  import { call, Item, List, Text } from "@kea/view";
  const line = (all: number[]) => all.map((n, at) => `${at ? "L" : "M"}${at * 10} ${40 - n}`).join(" ");
  export const render = (state: { sold: number[] } | null) => { const sold = state?.sold ?? []; return <>
    <box minCol={220} gap={12}>
      <col gap={4} pad={16} fill="floats" border="line" hover="hover"
        onPress={() => call("refresh")}>
        <text color="quiet">Sold today</text>
        <text size={40} weight="bold" tabular>{sold.at(-1) ?? 0}</text>
      </col>
      <box pad={16} fill="floats" border="line">
        {sold.length > 1 && <shape label="Sold in each hour" w="full" h={80}
          viewBox={`0 0 ${(sold.length - 1) * 10} 40`} d={line(sold)} stroke="active" strokeWidth={2} />}
      </box>
    </box>
    <List>{sold.map((n, at) => <Item key={at}><Text>{n} sold</Text></Item>)}</List></>; };

ELEMENTS: lower case is drawn as you say, with no look of its own. Capitals are Kea's parts. Mix them.
  <row> <col> <box>  from left to right, from top to bottom, and a plain place, mostly for one. A child with
                     'pin' lies over the others. They need no import
  <spacer>           takes the room that is left
  <text>             one look for all its words
  <rich items={[{ text: "3 ", bold: true }, { text: "late", color: "failed" }]}>   words with more than one
                     look: color, bold, weight, italic, mono, size, underline, strike, href
  <shape d viewBox="0 0 100 40" fill stroke strokeWidth>   the path of an SVG: a line, a pie, an icon. It
                     fills its w and h, and the line keeps its width. No text in it: use <text>
  <picture src="logo.png" fit="cover">   a PNG or JPEG in the folder of the plugin, at most 2 MB and 4
                     million pixels. Or fit="contain". Nothing comes from the network. When the
                     file changes, the old picture stays until the next 'plugin load'. A view shows
                     100 at most, and those of all views have 64 MB of memory (4 bytes a pixel)
  <TextArea name placeholder onSubmit autoFocus plain>  and  <Markdown>   as above. Both work in your design too
  <Field name placeholder onEnter plain>   'plain' has no frame, for one inside a <box> of yours. The
                     function gets nothing: onEnter={() => call("add", { who: field("who") })}

A PATCH, such as that of git diff or gh pr diff. A command of yours answers with its text, at most 1 MB:
  <row grow={1} minH={0}>
    <col w={220} scrollY>{files.map(…)}</col>
    <Diff from="patch" args={{ number, commit }} at={go} viewed={viewed}
      onFile={(file) => { shown = file; }} onViewed={(one) => call("viewed", one)}
      onLines={(lines) => { writes = lines; }}>
      {threads.map((t) => <Under key={t.id} file={t.file} side={t.side} line={t.line}><Row>{t.text}</Row></Under>)}
      {writes && <Under key="new" file={writes.file} side={writes.side} line={writes.to}>
        <Field name="say" onEnter={() => { call("comment", { ...writes, say: field("say") }); writes = null; }} /></Under>}
    </Diff></row>
- 'from' is a command without "changes": true. Kea asks again only when 'from' or 'args' is another one, or
  after a load: so give the commit too. The patch is not in the state, and the view does not get its text.
- at={{ file, side: "new", line: 12 }} goes there when it is another one. Only 'file' must be there. With
  another 'n' in it, it goes there again. 'viewed' has the files with a tick, which are folded.
- onLines gets { file, side, from, to }, and 'fromSide' when that is the other side: somebody pressed "+" or
  Enter on lines. onViewed gets { file, viewed }. onFile gets the file in view, and cannot call().
- <Under file side line> is a card below a line. A <Field> or <TextArea> in it has the keys at once after such a press.
- One <Diff> in a view, not in a <Head>, <Menu>, or <Card>. It takes the room that is left and scrolls by itself. Two sides from 680 points on,
  or say unified or split. The picture needs the pane, so that its command can run.

COLORS: ink, quiet, surface, floats, sidebar, line, active, done, warning, info, failed, needs_you, blue,
  yellow, hover (what is under the mouse), chosen (the row that one chose), selection (selected text),
  selected (the line of the cursor in an editor, not for rows). "done/20" is 20 % of one. Take these names:
  they are right in dark and in light. "#rrggbb" and "#rrggbbaa" are the same in both, so use them for a
  brand, with a fill of your own behind the text.
LIMITS: a text has 20,000 letters, all texts of a view 200,000, and the paths of all its shapes 256 KB.
CORNERS are round in Kea, and its parts have them by themselves. For a design of yours, radius="group" is a card
  or several rows, "control" a row, a button, or a field, "part" what lies in one of these, also a small button.
  What lies in something else has smaller corners. No number: so all fits to the rest of the window.
LENGTHS are in points. "row", "edge", and "step" are the sizes that Kea uses.
EQUAL COLUMNS: <box minCol={220} gap={12}> has as many as fit, each 220 wide or more. In a narrow pane they
  go below each other. A fixed number, such as the bars of a chart: <box cols={7} gap={8}>.
  Not 'grow' for this: it makes a child with more padding or a longer word wider.

ALL OF THEM TAKE (what is in brackets is about the word before it)
  size      w h (also "full" and "40%"), minW maxW minH maxH, grow, shrink, aspect
  room      pad px py pt pr pb pl, m mx my mt mr mb ml, gap
  place     align="start|center|end|stretch", justify="start|center|end|between", center, wrap, cols={3},
            minCol={220}, pin={{ top: 8, right: 8 }} (from the sides of its parent), offset={{ x, y }}
  look      fill, border, borderWidth, radius="group|control|part", outline, outlineWidth, opacity,
            shadow="raised|floating|overlay", gradient={["active", "blue"]}, angle={90}, clip
  scrolls   scrollY, scrollX, stickBottom (give it an h. The pane itself scrolls already), sticky (it stays at
            the top while the rest scrolls, such as tabs. Give it a fill)
  mouse     hover, press (both are colors), pressScale, cursor="pointer", hoverGroup (on a box. These are
            for what is in it:) revealOnHover, hoverGroupColor (of a text), hoverTransition={0.2}
  turns     scale, rotate (degrees), origin={{ x: 0.5, y: 0.5 }}
  motion    enter, exit="fade slide-up:8 scale:0.95 blur:2 spring:0.4" (when it comes or goes while the
            pane shows. In a list, give it a key), loop="spin:2" (or "blink:1:0.3", or
            "slide:2:0.5:0", half of its width to the right. A loop costs power all the time, so use
            one only while something runs)
  others    key, label (says what a shape or picture is, for a capture too), disabled
<text> AND <rich> TAKE
            color, size, weight="regular|medium|semibold|bold", lineHeight (points),
            tracking, mono, tabular, wrap, noWrap, truncate, fadeOut, maxLines,
            textAlign="start|center|end", selectable

EVENTS: a function that changes a variable of yours draws again. call() works in all but onHover.
  onPress, onMiddlePress. Enter and j, k reach each element with onPress. Kea draws a line around it
  onHover={(isOver) => …}
  onDrag={({ phase, x, y, w, h, dx, dy }) => …}   phase is "down", "move", or "up"
  onLink={(href) => …} on a <rich>. Without it, http and https open in the browser

The view begins at the edge of the pane, as lists do: give a design of yours a pad, such as pad="edge".
A pane is often narrow, 400 points or less. <box minCol={220}> is good for both.
Look at what you made, in dark, light, and narrow: "$KEA_BIN" guide plugin says how.
A page that has no data yet hides its errors, because the load draws only what is there: give the picture
--state '{"pulls": [{"number": 1, "title": "A"}]}' to draw it with data. What it keeps in memory is then null.
There is no absolute place outside the pane, no window over it but <Menu> and <Card>, no timer, no fonts of
your own, and no video. An error says the line, and what it takes.
