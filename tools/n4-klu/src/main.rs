use n4_klu::Klu;

fn main() -> anyhow::Result<()> {
    let mut replay = Klu::default();
    let mut live = Klu::default();
    let mut result = ddea_kernel::pfc::compare_backend(&mut replay, &mut live)?;
    result["replay_stats"] = replay.stats();
    result["live_stats"] = live.stats();
    println!("{result}");
    Ok(())
}
