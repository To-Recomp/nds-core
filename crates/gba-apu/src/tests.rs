use super::*;

fn on() -> Apu {
    let mut a = Apu::new();
    a.write_reg8(0x84, 0x80);
    a.write_reg8(0x81, 0xFF); // all channels L+R
    a.write_reg8(0x80, 0x77);
    a.write_reg8(0x82, 0x02); // PSG 100%
    a
}

#[test]
fn square_duty_and_period() {
    let mut a = on();
    a.write_reg8(0x62, 0x80); // duty 50%: 1 0 0 0 0 1 1 1
    a.write_reg8(0x63, 0xF0); // vol 15
    a.write_reg8(0x64, 0x00);
    a.write_reg8(0x65, 0x87); // freq 0x700 -> period (2048-1792)*16 = 4096 cycles/step
    let mut seen = vec![];
    for _ in 0..8 {
        seen.push(a.ch1.output());
        a.tick(4096);
    }
    assert_eq!(seen, vec![15, 0, 0, 0, 0, 15, 15, 15]);
    // one cycle early: no step yet
    let mut a = on();
    a.write_reg8(0x62, 0x80);
    a.write_reg8(0x63, 0xF0);
    a.write_reg8(0x64, 0x00);
    a.write_reg8(0x65, 0x87);
    a.tick(4095);
    assert_eq!(a.ch1.pos, 0);
    a.tick(1);
    assert_eq!(a.ch1.pos, 1);
}

#[test]
fn envelope_step() {
    let mut a = on();
    a.write_reg8(0x63, 0xF1); // vol 15, decrease, period 1
    a.write_reg8(0x65, 0x80);
    a.tick(CYCLES_PER_SEQ * 7);
    assert_eq!(a.ch1.vol, 15);
    a.tick(CYCLES_PER_SEQ); // step 7 clocks envelope
    assert_eq!(a.ch1.vol, 14);
    a.tick(CYCLES_PER_SEQ * 8);
    assert_eq!(a.ch1.vol, 13);
}

#[test]
fn length_cutoff() {
    let mut a = on();
    a.write_reg8(0x62, 0x3E); // length 62 -> counter 2
    a.write_reg8(0x63, 0xF0);
    a.write_reg8(0x65, 0xC0); // trigger + length enable
    assert_eq!(a.read_reg8(0x84) & 1, 1);
    a.tick(CYCLES_PER_SEQ); // step 0: counter 1
    assert_eq!(a.read_reg8(0x84) & 1, 1);
    a.tick(CYCLES_PER_SEQ * 2); // step 2: counter 0
    assert_eq!(a.read_reg8(0x84) & 1, 0);
}

#[test]
fn sweep_overflow_disables() {
    let mut a = on();
    a.write_reg8(0x60, 0x11); // period 1, add, shift 1
    a.write_reg8(0x63, 0xF0);
    a.write_reg8(0x64, 0x00);
    a.write_reg8(0x65, 0x86); // freq 0x600 = 1536; +768 = 2304 > 2047
                              // trigger-time overflow check kills it immediately
    assert_eq!(a.read_reg8(0x84) & 1, 0);

    let mut a = on();
    a.write_reg8(0x60, 0x11);
    a.write_reg8(0x63, 0xF0);
    a.write_reg8(0x64, 0x00);
    a.write_reg8(0x65, 0x83); // 768 -> 1152 -> 1728 ok; then 1728 -> 2592 overflows
    assert_eq!(a.read_reg8(0x84) & 1, 1);
    a.tick(CYCLES_PER_SEQ * 3); // steps 0,1,2: sweep clock at step 2
    assert_eq!(a.ch1.freq, 1152);
    assert_eq!(a.read_reg8(0x84) & 1, 1);
    a.tick(CYCLES_PER_SEQ * 4); // step 6: freq 1728, its next calc overflows
    assert_eq!(a.read_reg8(0x84) & 1, 0);
}

#[test]
fn wave_bank_switching() {
    let mut a = on();
    a.write_reg8(0x70, 0x00); // bank 0 playing, CPU sees bank 1
    a.write_reg8(0x90, 0xAB);
    a.write_reg8(0x70, 0x40); // bank 1 playing, CPU sees bank 0
    assert_eq!(a.read_reg8(0x90), 0x00);
    a.write_reg8(0x90, 0xCD);
    assert_eq!(a.ch3.ram[0][0], 0xCD);
    assert_eq!(a.ch3.ram[1][0], 0xAB);
    a.write_reg8(0x70, 0xC0); // enable, bank 1 playing
    a.write_reg8(0x73, 0x20); // 100%
    a.write_reg8(0x75, 0x80);
    assert_eq!(a.ch3.output(), 0xA);
    a.write_reg8(0x73, 0x40); // 50%
    assert_eq!(a.ch3.output(), 5);
    a.write_reg8(0x73, 0x60); // 25%
    assert_eq!(a.ch3.output(), 2);
    a.write_reg8(0x73, 0xE0); // force 75%
    assert_eq!(a.ch3.output(), 7);
}

#[test]
fn wave_dimension_64_sequences_banks() {
    let mut a = on();
    a.write_reg8(0x70, 0x00);
    a.write_reg8(0x90, 0x00); // writes to bank 1
    a.write_reg8(0x70, 0x40);
    a.write_reg8(0x70, 0xE0); // dim64, bank bit 1 -> CPU sees bank 0
    a.ch3.ram[1][0] = 0x70;
    a.write_reg8(0x73, 0x20);
    a.write_reg8(0x75, 0x80);
    a.ch3.pos = 32;
    assert_eq!(a.ch3.raw_sample(), 7);
}

#[test]
fn noise_lfsr_sequence() {
    let mut n = Noise::default();
    n.lfsr = 0x7FFF;
    let mut seq = vec![];
    for _ in 0..4 {
        n.step();
        seq.push(n.lfsr);
    }
    // 15-bit: 7FFF -> 3FFF -> 5FFF(1^1=0? no: bit0^bit1 of 3FFF = 0) computed by hand below
    assert_eq!(seq, vec![0x3FFF, 0x1FFF, 0x0FFF, 0x07FF]);
    let mut n = Noise::default();
    n.lfsr = 0x0001; // bit0=1, bit1=0 -> xor 1
    n.step();
    assert_eq!(n.lfsr, 0x4000);
    n.step(); // 0x4000: bit0=0 bit1=0 -> 0
    assert_eq!(n.lfsr, 0x2000);
    // 7-bit mode
    let mut n = Noise::default();
    n.width7 = true;
    n.lfsr = 0x0001;
    n.step();
    assert_eq!(n.lfsr, 0x4040);
}

#[test]
fn noise_divider() {
    let mut n = Noise::default();
    n.ratio = 0;
    n.shift = 0;
    assert_eq!(n.period(), 32);
    n.ratio = 3;
    n.shift = 2;
    assert_eq!(n.period(), 768);
}

#[test]
fn fifo_threshold_signalling() {
    let mut a = on();
    a.write_reg8(0x83, 0x40); // A on timer 0, B on timer 1
    for _ in 0..8 {
        a.fifo_push(0, 0x04030201);
    }
    assert_eq!(a.fifo[0].len, 32);
    // pop 15 -> 17 left: no request
    for _ in 0..15 {
        assert_eq!(a.timer_overflow(0), [false, false]);
    }
    assert_eq!(a.fifo[0].len, 17);
    assert_eq!(a.timer_overflow(0), [true, false]); // 16 left
    assert_eq!(a.fifo[0].cur, 4 - 0); // 16th byte popped: sequence 1,2,3,4 repeating
                                      // wrong timer: nothing
    assert_eq!(a.timer_overflow(1), [false, true]); // empty B counts as <= 16
}

#[test]
fn fifo_order_and_repeat_when_empty() {
    let mut a = on();
    a.fifo_push(1, 0xFF_80_7F_01); // bytes 01, 7F, 80, FF
    a.write_reg8(0x83, 0x40); // B on timer 1
    let mut got = vec![];
    for _ in 0..4 {
        a.timer_overflow(1);
        got.push(a.fifo[1].cur);
    }
    assert_eq!(got, vec![1, 127, -128, -1]);
    a.timer_overflow(1);
    assert_eq!(a.fifo[1].cur, -1);
    assert_eq!(a.timer_overflow(1), [false, true]);
}

#[test]
fn fifo_reset_bit() {
    let mut a = on();
    a.fifo_push(0, 0x01010101);
    a.write_reg8(0x83, 0x08);
    assert_eq!(a.fifo[0].len, 0);
    assert_eq!(a.read_reg8(0x83) & 0x08, 0);
}

#[test]
fn bias_clipping_and_dma_mix() {
    let mut a = Apu::new();
    a.write_reg8(0x84, 0x80);
    a.write_reg8(0x82, 0x04); // A 100%
    a.write_reg8(0x83, 0x03); // A -> R and L, timer 0
    a.fifo_push(0, 0x7F7F7F7F);
    a.timer_overflow(0);
    a.tick(512);
    let mut o = vec![];
    a.drain(&mut o);
    // 0x200 + 127*2 = 0x2FE
    assert_eq!(o, vec![(0xFE * 64) as i16; 2]);
    // clip high
    a.write_reg8(0x88, 0xFE);
    a.write_reg8(0x89, 0x03); // bias 0x3FE
    a.tick(512);
    let mut o = vec![];
    a.drain(&mut o);
    assert_eq!(o, vec![(0x1FF * 64) as i16; 2]);
    // clip low
    a.write_reg8(0x88, 0x00);
    a.write_reg8(0x89, 0x00);
    a.fifo_push(0, 0x80808080);
    for _ in 0..2 {
        a.timer_overflow(0);
    }
    a.fifo[0].cur = -128;
    a.tick(512);
    let mut o = vec![];
    a.drain(&mut o);
    assert_eq!(o, vec![-32768; 2]);
}

#[test]
fn bias_default_and_readback() {
    let a = Apu::new();
    assert_eq!(a.read_reg8(0x88), 0x00);
    assert_eq!(a.read_reg8(0x89), 0x02);
}

#[test]
fn silence_when_disabled_and_register_lock() {
    let mut a = Apu::new();
    a.write_reg8(0x63, 0xF0); // ignored
    assert_eq!(a.read_reg8(0x63), 0);
    a.fifo_push(0, 0x7F7F7F7F);
    a.write_reg8(0x83, 0x03);
    a.timer_overflow(0);
    a.tick(512 * 4);
    let mut o = vec![];
    a.drain(&mut o);
    assert_eq!(o, vec![0; 8]);
    // wave RAM stays writable
    a.write_reg8(0x91, 0x5A);
    assert_eq!(a.ch3.ram[1][1], 0x5A);
    // power cycle clears PSG regs
    a.write_reg8(0x84, 0x80);
    a.write_reg8(0x80, 0x77);
    assert_eq!(a.read_reg8(0x80), 0x77);
    a.write_reg8(0x84, 0x00);
    assert_eq!(a.read_reg8(0x80), 0);
}

#[test]
fn sample_count_per_tick() {
    let mut a = on();
    for _ in 0..16 {
        a.tick(1_048_576 / 16);
    }
    let mut o = vec![];
    a.drain(&mut o);
    assert_eq!(o.len(), 2 * 2048); // 1/16 s... 16*65536 cycles = 1/16 s
    let mut a = on();
    // odd chunking still totals 32768 per second
    let mut left = 16_777_216u32;
    while left > 0 {
        let c = left.min(1237);
        a.tick(c);
        left -= c;
    }
    let mut o = vec![];
    a.drain(&mut o);
    assert_eq!(o.len(), 2 * 32768);
}

#[test]
fn bias_resolution_bits_do_not_offset_the_output() {
    // SOUNDBIAS 0x4200 (bias level 0x200, resolution bits 01) is what games write; silence must stay at 0.
    let mut a = Apu::new();
    a.write_reg8(0x84, 0x80);
    a.write_reg8(0x88, 0x00);
    a.write_reg8(0x89, 0x42);
    a.tick(512 * 8);
    let mut out = Vec::new();
    a.drain(&mut out);
    assert!(!out.is_empty() && out.iter().all(|&s| s == 0), "{out:?}");
}
