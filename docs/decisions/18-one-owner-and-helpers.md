# 18. A project has one owner, and can use helpers

Decided by Oladayo on 27 December 2026: "i think we can no longer tie a session to a directory?", on one project over both machines "okay i like the idea", and: "I think it makes sense that a project should only be "owned" by one machine at a time?" "And ownership would be where the project is located. We could support moving projects later. But we could say pc owns the projects but it can use agents on the Mac to do something. Those agents only need to be provided with what they need to do their work". On the sidebar, between two pictures: "I prefer A".

## Decision

1. **The machine that a project was made on owns it:** its name, folders, tabs, and tasks. Nothing is copied or kept the same on two machines.
2. **What it starts on another machine lives in a place for guests there.** That is a project that says whose it is. It is made at the first start, and goes with its last pane, or 7 days after its last task is done. An agent there gets its task, its folder, and who gave it.
3. **The window shows projects and no machines.** A project of another machine says so below its name. Guests stand below their owner's project, and each says its machine. What a machine had when its connection ended stays, dimmed, with only the name of the machine as before, and one quiet row at the end says once that it is not connected. Only an owner that this window does not know has no such row, so its project says it.

## Not now

Moving a project to another machine. One list of the tasks of a project over both machines. A tree from an orchestrator to an agent on another machine.
