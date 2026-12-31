# memcpy and memset for the SP1 guest.
#
# SP1 charges each executed instruction, not elapsed time, so both functions jump into the middle of
# straight-line code instead of looping over single bytes or words. Every load and store is aligned.
# A misaligned copy may load a whole word around its first or last source byte.
	.text
	.option push
	.option norelax

	.macro	enter end, size, tmp		# jump to `size` bytes of code before `end`
	lla	\tmp, \end
	sub	\tmp, \tmp, \size
	jr	\tmp
	.endm

# void *memcpy(void *a0, const void *a1, size_t a2)
	.globl	memcpy
	.p2align	2
	.type	memcpy,@function
memcpy:
	or	a4, a0, a1
	andi	a4, a4, 7
	li	a6, 256
	mv	a3, a0
	bnez	a4, .Lmisaligned
.Laligned:				# a3, a1: aligned. a6 = 256
	bltu	a6, a2, .Lblocks
.Lwords:
	andi	a4, a2, 7
	sub	a2, a2, a4
	enter	.Lwords_end, a2, t0
	ld	a5, 248(a1)
	sd	a5, 248(a3)
	ld	a5, 240(a1)
	sd	a5, 240(a3)
	ld	a5, 232(a1)
	sd	a5, 232(a3)
	ld	a5, 224(a1)
	sd	a5, 224(a3)
	ld	a5, 216(a1)
	sd	a5, 216(a3)
	ld	a5, 208(a1)
	sd	a5, 208(a3)
	ld	a5, 200(a1)
	sd	a5, 200(a3)
	ld	a5, 192(a1)
	sd	a5, 192(a3)
	ld	a5, 184(a1)
	sd	a5, 184(a3)
	ld	a5, 176(a1)
	sd	a5, 176(a3)
	ld	a5, 168(a1)
	sd	a5, 168(a3)
	ld	a5, 160(a1)
	sd	a5, 160(a3)
	ld	a5, 152(a1)
	sd	a5, 152(a3)
	ld	a5, 144(a1)
	sd	a5, 144(a3)
	ld	a5, 136(a1)
	sd	a5, 136(a3)
	ld	a5, 128(a1)
	sd	a5, 128(a3)
	ld	a5, 120(a1)
	sd	a5, 120(a3)
	ld	a5, 112(a1)
	sd	a5, 112(a3)
	ld	a5, 104(a1)
	sd	a5, 104(a3)
	ld	a5, 96(a1)
	sd	a5, 96(a3)
	ld	a5, 88(a1)
	sd	a5, 88(a3)
	ld	a5, 80(a1)
	sd	a5, 80(a3)
	ld	a5, 72(a1)
	sd	a5, 72(a3)
	ld	a5, 64(a1)
	sd	a5, 64(a3)
	ld	a5, 56(a1)
	sd	a5, 56(a3)
	ld	a5, 48(a1)
	sd	a5, 48(a3)
	ld	a5, 40(a1)
	sd	a5, 40(a3)
	ld	a5, 32(a1)
	sd	a5, 32(a3)
	ld	a5, 24(a1)
	sd	a5, 24(a3)
	ld	a5, 16(a1)
	sd	a5, 16(a3)
	ld	a5, 8(a1)
	sd	a5, 8(a3)
	ld	a5, 0(a1)
	sd	a5, 0(a3)
.Lwords_end:
	bnez	a4, .Ltail
	ret
.Lblocks:
	ld	a5, 0(a1)
	sd	a5, 0(a3)
	ld	a5, 8(a1)
	sd	a5, 8(a3)
	ld	a5, 16(a1)
	sd	a5, 16(a3)
	ld	a5, 24(a1)
	sd	a5, 24(a3)
	ld	a5, 32(a1)
	sd	a5, 32(a3)
	ld	a5, 40(a1)
	sd	a5, 40(a3)
	ld	a5, 48(a1)
	sd	a5, 48(a3)
	ld	a5, 56(a1)
	sd	a5, 56(a3)
	ld	a5, 64(a1)
	sd	a5, 64(a3)
	ld	a5, 72(a1)
	sd	a5, 72(a3)
	ld	a5, 80(a1)
	sd	a5, 80(a3)
	ld	a5, 88(a1)
	sd	a5, 88(a3)
	ld	a5, 96(a1)
	sd	a5, 96(a3)
	ld	a5, 104(a1)
	sd	a5, 104(a3)
	ld	a5, 112(a1)
	sd	a5, 112(a3)
	ld	a5, 120(a1)
	sd	a5, 120(a3)
	ld	a5, 128(a1)
	sd	a5, 128(a3)
	ld	a5, 136(a1)
	sd	a5, 136(a3)
	ld	a5, 144(a1)
	sd	a5, 144(a3)
	ld	a5, 152(a1)
	sd	a5, 152(a3)
	ld	a5, 160(a1)
	sd	a5, 160(a3)
	ld	a5, 168(a1)
	sd	a5, 168(a3)
	ld	a5, 176(a1)
	sd	a5, 176(a3)
	ld	a5, 184(a1)
	sd	a5, 184(a3)
	ld	a5, 192(a1)
	sd	a5, 192(a3)
	ld	a5, 200(a1)
	sd	a5, 200(a3)
	ld	a5, 208(a1)
	sd	a5, 208(a3)
	ld	a5, 216(a1)
	sd	a5, 216(a3)
	ld	a5, 224(a1)
	sd	a5, 224(a3)
	ld	a5, 232(a1)
	sd	a5, 232(a3)
	ld	a5, 240(a1)
	sd	a5, 240(a3)
	ld	a5, 248(a1)
	sd	a5, 248(a3)
	addi	a1, a1, 256
	addi	a3, a3, 256
	addi	a2, a2, -256
	bltu	a6, a2, .Lblocks
	j	.Lwords
.Ltail:
	add	a1, a1, a2
	add	a3, a3, a2
.Lbytes:				# a4 < 16
	slli	a4, a4, 3
	enter	.Lbytes_end, a4, t0
	lbu	a5, 14(a1)
	sb	a5, 14(a3)
	lbu	a5, 13(a1)
	sb	a5, 13(a3)
	lbu	a5, 12(a1)
	sb	a5, 12(a3)
	lbu	a5, 11(a1)
	sb	a5, 11(a3)
	lbu	a5, 10(a1)
	sb	a5, 10(a3)
	lbu	a5, 9(a1)
	sb	a5, 9(a3)
	lbu	a5, 8(a1)
	sb	a5, 8(a3)
	lbu	a5, 7(a1)
	sb	a5, 7(a3)
	lbu	a5, 6(a1)
	sb	a5, 6(a3)
	lbu	a5, 5(a1)
	sb	a5, 5(a3)
	lbu	a5, 4(a1)
	sb	a5, 4(a3)
	lbu	a5, 3(a1)
	sb	a5, 3(a3)
	lbu	a5, 2(a1)
	sb	a5, 2(a3)
	lbu	a5, 1(a1)
	sb	a5, 1(a3)
	lbu	a5, 0(a1)
	sb	a5, 0(a3)
.Lbytes_end:
	ret

.Lmisaligned:
	li	a5, 32
	mv	a4, a2
	beq	a2, a5, .Lhash
	li	a5, 16
	bltu	a2, a5, .Lbytes
.Lalign:				# copy up to 7 bytes to align a3
	neg	a4, a3
	andi	a4, a4, 7
	beqz	a4, .Lhead_done
	slli	t1, a4, 3
	enter	.Lhead_end, t1, t0
	lbu	a5, 6(a1)
	sb	a5, 6(a3)
	lbu	a5, 5(a1)
	sb	a5, 5(a3)
	lbu	a5, 4(a1)
	sb	a5, 4(a3)
	lbu	a5, 3(a1)
	sb	a5, 3(a3)
	lbu	a5, 2(a1)
	sb	a5, 2(a3)
	lbu	a5, 1(a1)
	sb	a5, 1(a3)
	lbu	a5, 0(a1)
	sb	a5, 0(a3)
.Lhead_end:
	add	a3, a3, a4
	add	a1, a1, a4
	sub	a2, a2, a4
.Lhead_done:
	andi	a7, a1, 7
	beqz	a7, .Laligned
	sub	a1, a1, a7		# a word of a3 joins two words of a1: low >> t1 | high << t2
	slli	t1, a7, 3
	neg	t2, t1
	li	a5, 64
	bltu	a5, a2, .Lshift_blocks
.Lshift:				# 8 <= a2 <= 64
	andi	a4, a2, 7
	sub	a2, a2, a4
	add	t3, a1, a2
	ld	t4, 0(t3)
	add	t5, a2, a2		# 20 bytes of code per word
	srli	t6, a2, 1
	sll	t4, t4, t2
	add	t5, t5, t6
	enter	.Lshift_end, t5, t0
	ld	a5, 56(a1)
	srl	t5, a5, t1
	or	t5, t5, t4
	sd	t5, 56(a3)
	sll	t4, a5, t2
	ld	a5, 48(a1)
	srl	t5, a5, t1
	or	t5, t5, t4
	sd	t5, 48(a3)
	sll	t4, a5, t2
	ld	a5, 40(a1)
	srl	t5, a5, t1
	or	t5, t5, t4
	sd	t5, 40(a3)
	sll	t4, a5, t2
	ld	a5, 32(a1)
	srl	t5, a5, t1
	or	t5, t5, t4
	sd	t5, 32(a3)
	sll	t4, a5, t2
	ld	a5, 24(a1)
	srl	t5, a5, t1
	or	t5, t5, t4
	sd	t5, 24(a3)
	sll	t4, a5, t2
	ld	a5, 16(a1)
	srl	t5, a5, t1
	or	t5, t5, t4
	sd	t5, 16(a3)
	sll	t4, a5, t2
	ld	a5, 8(a1)
	srl	t5, a5, t1
	or	t5, t5, t4
	sd	t5, 8(a3)
	sll	t4, a5, t2
	ld	a5, 0(a1)
	srl	t5, a5, t1
	or	t5, t5, t4
	sd	t5, 0(a3)
	sll	t4, a5, t2
.Lshift_end:
	beqz	a4, .Lreturn
	add	a3, a3, a2
	add	a1, t3, a7
	j	.Lbytes
.Lreturn:
	ret
.Lshift_blocks:
	ld	t4, 0(a1)
	srl	t4, t4, t1
.Lshift_loop:
	ld	a4, 8(a1)
	sll	t5, a4, t2
	or	t5, t5, t4
	sd	t5, 0(a3)
	srl	t4, a4, t1
	ld	a4, 16(a1)
	sll	t5, a4, t2
	or	t5, t5, t4
	sd	t5, 8(a3)
	srl	t4, a4, t1
	ld	a4, 24(a1)
	sll	t5, a4, t2
	or	t5, t5, t4
	sd	t5, 16(a3)
	srl	t4, a4, t1
	ld	a4, 32(a1)
	sll	t5, a4, t2
	or	t5, t5, t4
	sd	t5, 24(a3)
	srl	t4, a4, t1
	ld	a4, 40(a1)
	sll	t5, a4, t2
	or	t5, t5, t4
	sd	t5, 32(a3)
	srl	t4, a4, t1
	ld	a4, 48(a1)
	sll	t5, a4, t2
	or	t5, t5, t4
	sd	t5, 40(a3)
	srl	t4, a4, t1
	ld	a4, 56(a1)
	sll	t5, a4, t2
	or	t5, t5, t4
	sd	t5, 48(a3)
	srl	t4, a4, t1
	ld	a4, 64(a1)
	sll	t5, a4, t2
	or	t5, t5, t4
	sd	t5, 56(a3)
	srl	t4, a4, t1
	addi	a1, a1, 64
	addi	a3, a3, 64
	addi	a2, a2, -64
	bltu	a5, a2, .Lshift_loop
	li	a4, 8
	bgeu	a2, a4, .Lshift
	mv	a4, a2
	add	a1, a1, a7
	j	.Lbytes

.Lhash:					# 32 bytes. An aligned source needs no byte loads
	andi	a5, a1, 7
	andi	a4, a3, 7
	bnez	a5, .Lalign
	ld	t1, 0(a1)
	ld	t2, 8(a1)
	ld	t3, 16(a1)
	ld	t4, 24(a1)
	slli	a4, a4, 7
	lla	t0, .Lhash_table-128
	add	t0, t0, a4
	jr	t0
.Lhash_table:
	sb	t1, 0(a3)
	srli	a5, t1, 8
	sh	a5, 1(a3)
	srli	a5, t1, 24
	sw	a5, 3(a3)
	srli	a5, t1, 56
	slli	a6, t2, 8
	or	a5, a5, a6
	sd	a5, 7(a3)
	srli	a5, t2, 56
	slli	a6, t3, 8
	or	a5, a5, a6
	sd	a5, 15(a3)
	srli	a5, t3, 56
	slli	a6, t4, 8
	or	a5, a5, a6
	sd	a5, 23(a3)
	srli	a5, t4, 56
	sb	a5, 31(a3)
	ret
	.fill	12, 4, 0x00000013	# nop, so that each case has 128 bytes
	sh	t1, 0(a3)
	srli	a5, t1, 16
	sw	a5, 2(a3)
	srli	a5, t1, 48
	slli	a6, t2, 16
	or	a5, a5, a6
	sd	a5, 6(a3)
	srli	a5, t2, 48
	slli	a6, t3, 16
	or	a5, a5, a6
	sd	a5, 14(a3)
	srli	a5, t3, 48
	slli	a6, t4, 16
	or	a5, a5, a6
	sd	a5, 22(a3)
	srli	a5, t4, 48
	sh	a5, 30(a3)
	ret
	.fill	14, 4, 0x00000013
	sb	t1, 0(a3)
	srli	a5, t1, 8
	sw	a5, 1(a3)
	srli	a5, t1, 40
	slli	a6, t2, 24
	or	a5, a5, a6
	sd	a5, 5(a3)
	srli	a5, t2, 40
	slli	a6, t3, 24
	or	a5, a5, a6
	sd	a5, 13(a3)
	srli	a5, t3, 40
	slli	a6, t4, 24
	or	a5, a5, a6
	sd	a5, 21(a3)
	srli	a5, t4, 40
	sh	a5, 29(a3)
	srli	a5, t4, 56
	sb	a5, 31(a3)
	ret
	.fill	12, 4, 0x00000013
	sw	t1, 0(a3)
	srli	a5, t1, 32
	slli	a6, t2, 32
	or	a5, a5, a6
	sd	a5, 4(a3)
	srli	a5, t2, 32
	slli	a6, t3, 32
	or	a5, a5, a6
	sd	a5, 12(a3)
	srli	a5, t3, 32
	slli	a6, t4, 32
	or	a5, a5, a6
	sd	a5, 20(a3)
	srli	a5, t4, 32
	sw	a5, 28(a3)
	ret
	.fill	16, 4, 0x00000013
	sb	t1, 0(a3)
	srli	a5, t1, 8
	sh	a5, 1(a3)
	srli	a5, t1, 24
	slli	a6, t2, 40
	or	a5, a5, a6
	sd	a5, 3(a3)
	srli	a5, t2, 24
	slli	a6, t3, 40
	or	a5, a5, a6
	sd	a5, 11(a3)
	srli	a5, t3, 24
	slli	a6, t4, 40
	or	a5, a5, a6
	sd	a5, 19(a3)
	srli	a5, t4, 24
	sw	a5, 27(a3)
	srli	a5, t4, 56
	sb	a5, 31(a3)
	ret
	.fill	12, 4, 0x00000013
	sh	t1, 0(a3)
	srli	a5, t1, 16
	slli	a6, t2, 48
	or	a5, a5, a6
	sd	a5, 2(a3)
	srli	a5, t2, 16
	slli	a6, t3, 48
	or	a5, a5, a6
	sd	a5, 10(a3)
	srli	a5, t3, 16
	slli	a6, t4, 48
	or	a5, a5, a6
	sd	a5, 18(a3)
	srli	a5, t4, 16
	sw	a5, 26(a3)
	srli	a5, t4, 48
	sh	a5, 30(a3)
	ret
	.fill	14, 4, 0x00000013
	sb	t1, 0(a3)
	srli	a5, t1, 8
	slli	a6, t2, 56
	or	a5, a5, a6
	sd	a5, 1(a3)
	srli	a5, t2, 8
	slli	a6, t3, 56
	or	a5, a5, a6
	sd	a5, 9(a3)
	srli	a5, t3, 8
	slli	a6, t4, 56
	or	a5, a5, a6
	sd	a5, 17(a3)
	srli	a5, t4, 8
	sw	a5, 25(a3)
	srli	a5, t4, 40
	sh	a5, 29(a3)
	srli	a5, t4, 56
	sb	a5, 31(a3)
	ret
	.size	memcpy, .-memcpy

# void *memset(void *a0, int a1, size_t a2)
	.globl	memset
	.p2align	2
	.type	memset,@function
memset:
	andi	a4, a0, 7
	li	a5, 16
	mv	a3, a0
	bltu	a2, a5, .Lset_short
	bnez	a4, .Lset_align
.Lset_aligned:				# a3 aligned, a2 >= 8
	li	a5, 512
	bnez	a1, .Lset_spread
.Lset_spread_done:
	bltu	a5, a2, .Lset_blocks
.Lset_words:
	andi	a4, a2, 7
	sub	a2, a2, a4
	srli	t1, a2, 1		# 4 bytes of code per word
	enter	.Lset_words_end, t1, t0
	sd	a1, 504(a3)
	sd	a1, 496(a3)
	sd	a1, 488(a3)
	sd	a1, 480(a3)
	sd	a1, 472(a3)
	sd	a1, 464(a3)
	sd	a1, 456(a3)
	sd	a1, 448(a3)
	sd	a1, 440(a3)
	sd	a1, 432(a3)
	sd	a1, 424(a3)
	sd	a1, 416(a3)
	sd	a1, 408(a3)
	sd	a1, 400(a3)
	sd	a1, 392(a3)
	sd	a1, 384(a3)
	sd	a1, 376(a3)
	sd	a1, 368(a3)
	sd	a1, 360(a3)
	sd	a1, 352(a3)
	sd	a1, 344(a3)
	sd	a1, 336(a3)
	sd	a1, 328(a3)
	sd	a1, 320(a3)
	sd	a1, 312(a3)
	sd	a1, 304(a3)
	sd	a1, 296(a3)
	sd	a1, 288(a3)
	sd	a1, 280(a3)
	sd	a1, 272(a3)
	sd	a1, 264(a3)
	sd	a1, 256(a3)
	sd	a1, 248(a3)
	sd	a1, 240(a3)
	sd	a1, 232(a3)
	sd	a1, 224(a3)
	sd	a1, 216(a3)
	sd	a1, 208(a3)
	sd	a1, 200(a3)
	sd	a1, 192(a3)
	sd	a1, 184(a3)
	sd	a1, 176(a3)
	sd	a1, 168(a3)
	sd	a1, 160(a3)
	sd	a1, 152(a3)
	sd	a1, 144(a3)
	sd	a1, 136(a3)
	sd	a1, 128(a3)
	sd	a1, 120(a3)
	sd	a1, 112(a3)
	sd	a1, 104(a3)
	sd	a1, 96(a3)
	sd	a1, 88(a3)
	sd	a1, 80(a3)
	sd	a1, 72(a3)
	sd	a1, 64(a3)
	sd	a1, 56(a3)
	sd	a1, 48(a3)
	sd	a1, 40(a3)
	sd	a1, 32(a3)
	sd	a1, 24(a3)
	sd	a1, 16(a3)
	sd	a1, 8(a3)
	sd	a1, 0(a3)
.Lset_words_end:
	bnez	a4, .Lset_tail
	ret
.Lset_blocks:
	sd	a1, 0(a3)
	sd	a1, 8(a3)
	sd	a1, 16(a3)
	sd	a1, 24(a3)
	sd	a1, 32(a3)
	sd	a1, 40(a3)
	sd	a1, 48(a3)
	sd	a1, 56(a3)
	sd	a1, 64(a3)
	sd	a1, 72(a3)
	sd	a1, 80(a3)
	sd	a1, 88(a3)
	sd	a1, 96(a3)
	sd	a1, 104(a3)
	sd	a1, 112(a3)
	sd	a1, 120(a3)
	sd	a1, 128(a3)
	sd	a1, 136(a3)
	sd	a1, 144(a3)
	sd	a1, 152(a3)
	sd	a1, 160(a3)
	sd	a1, 168(a3)
	sd	a1, 176(a3)
	sd	a1, 184(a3)
	sd	a1, 192(a3)
	sd	a1, 200(a3)
	sd	a1, 208(a3)
	sd	a1, 216(a3)
	sd	a1, 224(a3)
	sd	a1, 232(a3)
	sd	a1, 240(a3)
	sd	a1, 248(a3)
	sd	a1, 256(a3)
	sd	a1, 264(a3)
	sd	a1, 272(a3)
	sd	a1, 280(a3)
	sd	a1, 288(a3)
	sd	a1, 296(a3)
	sd	a1, 304(a3)
	sd	a1, 312(a3)
	sd	a1, 320(a3)
	sd	a1, 328(a3)
	sd	a1, 336(a3)
	sd	a1, 344(a3)
	sd	a1, 352(a3)
	sd	a1, 360(a3)
	sd	a1, 368(a3)
	sd	a1, 376(a3)
	sd	a1, 384(a3)
	sd	a1, 392(a3)
	sd	a1, 400(a3)
	sd	a1, 408(a3)
	sd	a1, 416(a3)
	sd	a1, 424(a3)
	sd	a1, 432(a3)
	sd	a1, 440(a3)
	sd	a1, 448(a3)
	sd	a1, 456(a3)
	sd	a1, 464(a3)
	sd	a1, 472(a3)
	sd	a1, 480(a3)
	sd	a1, 488(a3)
	sd	a1, 496(a3)
	sd	a1, 504(a3)
	addi	a3, a3, 512
	addi	a2, a2, -512
	bltu	a5, a2, .Lset_blocks
	j	.Lset_words
.Lset_tail:
	add	a3, a3, a2
	mv	a2, a4
.Lset_short:				# a2 < 16
	slli	a2, a2, 2
	enter	.Lset_short_end, a2, t0
	sb	a1, 14(a3)
	sb	a1, 13(a3)
	sb	a1, 12(a3)
	sb	a1, 11(a3)
	sb	a1, 10(a3)
	sb	a1, 9(a3)
	sb	a1, 8(a3)
	sb	a1, 7(a3)
	sb	a1, 6(a3)
	sb	a1, 5(a3)
	sb	a1, 4(a3)
	sb	a1, 3(a3)
	sb	a1, 2(a3)
	sb	a1, 1(a3)
	sb	a1, 0(a3)
.Lset_short_end:
	ret
.Lset_align:
	neg	a4, a4
	addi	a4, a4, 8
	slli	t1, a4, 2
	enter	.Lset_align_end, t1, t0
	sb	a1, 6(a3)
	sb	a1, 5(a3)
	sb	a1, 4(a3)
	sb	a1, 3(a3)
	sb	a1, 2(a3)
	sb	a1, 1(a3)
	sb	a1, 0(a3)
.Lset_align_end:
	add	a3, a3, a4
	sub	a2, a2, a4
	j	.Lset_aligned
.Lset_spread:				# repeat the byte in each byte of a1
	andi	a1, a1, 255
	slli	a4, a1, 8
	or	a1, a1, a4
	slli	a4, a1, 16
	or	a1, a1, a4
	slli	a4, a1, 32
	or	a1, a1, a4
	j	.Lset_spread_done
	.size	memset, .-memset
	.option pop
