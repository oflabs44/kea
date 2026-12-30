---
name: kea-plugin-author
description: Builds a plugin for Kea, which puts something of the person's own into the window of this development environment. Use it in a pane of Kea when the person wants something to see or to use there, such as "show me ... in a pane", "make me a dashboard", "a list of ... in Kea", a chart, a board, or a status page, "watch ... and tell me", "put ... in the footer" or status bar, a command or button for their own work, or a change to a plugin of Kea.
---

# Write a plugin for Kea

A plugin adds commands to Kea, and can work by itself and show a view in a pane. It is a folder with
plugin.json and background.ts, and view.tsx for a view. You write it while Kea runs, and nobody is
asked anything. Call Kea as "$KEA_BIN". Where that variable is not set, use kea.

## 1. What does the wish need?

| The person wants | You write |
| --- | --- |
| to do something when they ask | a command |
| a few words that are always there, such as "38% left", or a small ring that fills | `footer()` in background.ts |
| something that is looked up again and again, or to be told | `start` with a timer, and `notify()` |
| to see a list, numbers, a chart, a page | a view in a pane |
| the same for all projects, always one click away, as the Board is | a view with a `"page"` in plugin.json |

## 2. Make it

    "$KEA_BIN" plugin new NAME --view    writes one that works, says its folder, and runs it
    "$KEA_BIN" plugin new NAME           the same without a view

Read what you need before you write:

    "$KEA_BIN" guide background   plugin.json, programs, the state, timers, notify, footer
    "$KEA_BIN" guide view         view.tsx: Kea's parts, or a design of your own with colors, shapes, pictures
    "$KEA_BIN" guide examples     two whole plugins to copy from

Did the person say nothing about the look? Use only Kea's parts. Did they? Build that look.
Corners in Kea are round. Its parts have them by themselves, and a box of your own gets them with radius="group".

## 3. Load it

    "$KEA_BIN" plugin load NAME   after each change. An error has the file and the line, and then
                                  the version before goes on
    "$KEA_BIN" NAME COMMAND       try each command yourself
    "$KEA_BIN" plugin list        an error of `start` or of a timer shows only here. So does the footer

## 4. LOOK at it

A view that you did not see is not done. Show it, and take three pictures of it, into a folder for
scratch files and not into the project:

    "$KEA_BIN" split --view NAME     shows it beside your pane, and says the number, such as 7
    "$KEA_BIN" capture 7             its words, or why it cannot be drawn
    "$KEA_BIN" capture 7 --picture /tmp/NAME-dark.png --theme dark
    "$KEA_BIN" capture 7 --picture /tmp/NAME-light.png --theme light
    "$KEA_BIN" capture 7 --picture /tmp/NAME-narrow.png --width 400

OPEN each picture with your tool that reads images, and compare it with the wish, part by part. Is
text cut off or hard to read? Does something overlap, or stick to an edge? Is the chart there? Do the
parts go below each other when narrow? Look also at it before there is data, with one more picture:
`--picture /tmp/NAME-empty.png --state null`. With `--state`, `memory` is `null` too.
When you cannot see pictures, say so, and do not say how it looks.

## 5. Mend it

Change, load, and take the pictures again, until they show what the person wished. Then say what you
made, and that it opens with `"$KEA_BIN" split --view NAME`. One with a page has its icon in the foot of the
sidebar.
