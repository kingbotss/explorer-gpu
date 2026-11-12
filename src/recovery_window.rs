use explorer::recovery::{Record, Store};
use gpui::{prelude::*, *};
pub fn open(cx: &mut App) {
    let store = Store::user();
    let records = match store.list() {
        Ok(records) => records,
        Err(error) => {
            eprintln!("Cannot read editor recovery: {error}");
            return;
        }
    };
    let _ = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(900.), px(560.)),
                cx,
            ))),
            titlebar: Some(TitlebarOptions {
                title: Some("Recover editor documents".into()),
                ..Default::default()
            }),
            ..Default::default()
        },
        |_, cx| {
            cx.new(|_| Recovery {
                store,
                records,
                notice: String::new(),
                confirm: None,
            })
        },
    );
    crate::native::set_main_window_count(cx.windows().len());
}
pub fn startup(cx: &mut App) {
    if Store::user()
        .list()
        .is_ok_and(|records| !records.is_empty())
    {
        open(cx);
    }
}
struct Recovery {
    store: Store,
    records: Vec<Record>,
    notice: String,
    confirm: Option<usize>,
}
impl Render for Recovery {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().flex().flex_col().bg(rgb(0xffffff)).text_color(rgb(0x253047)).text_size(px(13.))
            .on_action(cx.listener(|_,_:&crate::Quit,_,cx|cx.quit()))
            .child(div().p_4().bg(rgb(0xf3f5fa)).child("Recovered editor documents — restore opens your edits without writing the original file."))
            .child(div().id("recovery-list").flex_1().min_h_0().overflow_y_scroll().children(self.records.iter().enumerate().map(|(index,record)|div().flex().items_center().gap_3().p_3().border_b_1().border_color(rgb(0xe0e5ed))
                .child(div().flex_1().min_w_0().child(record.original.to_string_lossy().into_owned()))
                .child(div().id(("restore-recovery",index)).cursor_pointer().child("Restore").on_click(cx.listener(move|this,_,_,cx|{
                    let result=this.store.read(&this.records[index].file).and_then(|snapshot|crate::editor_window::open_recovered(snapshot,cx));this.notice=match result{Ok(())=>"Recovered edits opened. Save them when ready.".into(),Err(error)=>error.to_string()};cx.notify();
                })))
                .child(div().id(("discard-recovery",index)).cursor_pointer().child("Discard…").on_click(cx.listener(move|this,_,_,cx|{this.confirm=Some(index);cx.notify();}))))))
            .when_some(self.confirm,|d,index|d.child(div().flex().gap_3().p_3().bg(rgb(0xffe8bf)).child("Permanently discard this recovery snapshot?")
                .child(div().id("confirm-discard-recovery").cursor_pointer().child("Discard snapshot").on_click(cx.listener(move|this,_,_,cx|{if let Some(record)=this.records.get(index){if let Err(error)=this.store.remove(&record.original){this.notice=error.to_string();}}this.confirm=None;this.records=this.store.list().unwrap_or_default();cx.notify();})))
                .child(div().id("cancel-discard-recovery").cursor_pointer().child("Cancel").on_click(cx.listener(|this,_,_,cx|{this.confirm=None;cx.notify();}))))
            )
            .child(div().p_3().child(if self.records.is_empty(){"No recovery snapshots are available.".into()}else{self.notice.clone()}))
    }
}
