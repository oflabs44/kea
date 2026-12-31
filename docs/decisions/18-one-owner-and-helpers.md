# 18. A project has one owner, and can use helpers

Decided by Oladayo on 27 December 2026: "i think we can no longer tie a session to a directory?", on one project over both machines "okay i like the idea", and: "I think it makes sense that a project should only be "owned" by one machine at a time?" "And ownership would be where the project is located. We could support moving projects later. But we could say pc owns the projects but it can use agents on the Mac to do something. Those agents only need to be provided with what they need to do their work". On the sidebar, between two pictures: "I prefer A".

**Changed by [decision 19](19-local-or-in-cloudflare.md):** point 1 counts only for a local project. A remote one, in the account, has no owner, and its files are the same on each computer.

**Point 2 is ended by [decision 20](20-project-owns-conversations.md)** (29 December 2026): a local project is completely on one server, with all its agents. Agents on two servers need a remote project. So there is no place for guests any more, and what point 3 says of guests is over too. A place that an older Kea made is a normal local project now.

## Decision

1. **The machine that a project was made on owns it:** its name, folders, tabs, and tasks. Nothing is copied or kept the same on two machines.
2. **What it starts on another machine lives in a place for guests there.** That is a project that says whose it is. It is made at the first start, and goes with its last pane, or 7 days after its last task is done. An agent there gets its task, its folder, and who gave it.
3. **The window shows projects and no machines.** A project of another machine says so below its name. Guests stand below their owner's project, and each says its machine. A guest that works for an agent of the project stands below that one, as a helper on the same machine does. What a machine had when its connection ended stays, dimmed, and the small screen before the name of the machine is crossed out, also for an owner that this window does not know. A sign says it and no words (Oladayo, 27 December 2026). A machine that is away and that no row names has a row at the end, with the same sign.
