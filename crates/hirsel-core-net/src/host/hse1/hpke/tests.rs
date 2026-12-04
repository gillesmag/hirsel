use super::*;
use hirsel_core_ids::hex;

#[test]
fn appendix_a3_level5_wire() {
    // draft-ietf-hpke-pq-05 Appendix A.3. skRm is the serialized key, not ikmR.
    let fixture = include_str!("../testdata/hpke-pq-05-a3.txt");
    let get = |field: &str| {
        fixture
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(' ')?;
                (name == field).then(|| hex::decode(value).unwrap())
            })
            .unwrap()
    };
    let private = PrivateKey::from_seed(&get("skRm").try_into().unwrap()).unwrap();
    let public = get("pkRm");
    assert_eq!(private.public().unwrap().as_slice(), public);
    let seed = get("ikmE");
    let info = get("info");
    let mut enc = [0; ENC_LEN];
    let mut len = 0;
    let mut sender = Context::new().unwrap();
    // SAFETY: fresh context, fixed suite pointers, and disjoint, live buffers.
    // Deterministic sender setup is used only with the public draft seed here.
    let ok = unsafe {
        lc::EVP_HPKE_CTX_setup_sender_with_seed_for_testing(
            sender.0.as_ptr(),
            enc.as_mut_ptr(),
            &mut len,
            enc.len(),
            lc::EVP_hpke_mlkem1024(),
            lc::EVP_hpke_hkdf_sha384(),
            lc::EVP_hpke_aes_256_gcm(),
            public.as_ptr(),
            public.len(),
            info.as_ptr(),
            info.len(),
            seed.as_ptr(),
            seed.len(),
        )
    };
    assert_eq!(ok, 1);
    assert_eq!(&enc[..len], get("enc"));
    let mut receiver = Context::receiver(&private, &enc, &info).unwrap();
    for i in 0..3 {
        let plain = get(&format!("pt{i}"));
        let aad = get(&format!("aad{i}"));
        let expected = get(&format!("ct{i}"));
        let mut ciphertext = vec![0; expected.len()];
        sender.seal(&plain, &aad, &mut ciphertext).unwrap();
        assert_eq!(ciphertext, expected);
        let mut opened = vec![0; plain.len()];
        receiver.open(&expected, &aad, &mut opened).unwrap();
        assert_eq!(opened, plain);
    }
    let mut exported = [0; 32];
    let label = b"pseudorandom0";
    // SAFETY: receiver is set up and the input label and output are disjoint.
    let ok = unsafe {
        lc::EVP_HPKE_CTX_export(
            receiver.0.as_ptr(),
            exported.as_mut_ptr(),
            exported.len(),
            label.as_ptr(),
            label.len(),
        )
    };
    assert_eq!(ok, 1);
    assert_eq!(exported.as_slice(), get("exported"));
}
