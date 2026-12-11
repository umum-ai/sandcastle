# demo/infra

The demo project's stack repository. `stack/` is the stack (its entry
directory); `modules/notice/` is the module it calls. This file is outside the
stack's closure: neither its digest nor its bundle holds it, and a change to it
(the ref outside-change) needs no approval.

Changed by outside-change: the stack's closure is main's, so is its digest.
