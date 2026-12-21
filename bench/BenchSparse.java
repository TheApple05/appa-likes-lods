package dev.horizonlab.bench;

import java.io.*;
import java.util.concurrent.ArrayBlockingQueue;
import java.util.zip.*;
import java.nio.*;
import java.nio.file.*;
import net.minecraft.client.Minecraft;
import static org.lwjgl.opengl.GL43C.*;

/** Optional local observation. A pair of readback rings keeps image encoding
 * and the GPU/CPU rendezvous out of the first 7 submitted frames. */
final class BenchSparse {
    private static final int W=160,H=90,N=W*H*4,RING=8,HEADER=108;
    private static final String SOURCE="""
        #version 430 core
        layout(local_size_x=8,local_size_y=8) in;
        layout(binding=0) uniform sampler2D sourceDepth;
        layout(std430,binding=0) buffer Output { float depth[]; };
        void main(){
            ivec2 loc=ivec2(gl_GlobalInvocationID.xy), grid=ivec2(160,90);
            if(any(greaterThanEqual(loc,grid)))return;
            ivec2 size=textureSize(sourceDepth,0);
            ivec2 p=(loc*2+1)*size/(grid*2);
            depth[loc.y*grid.x+loc.x]=texelFetch(sourceDepth,ivec2(p.x,size.y-p.y-1),0).r;
        }
        """;
    private static final class Slot {
        int main,other,num;
        double x,y,z;
        float[] primary,secondary;
        long micros;
    }
    private static int program,serial;
    private static long first,last;
    private static Slot current;
    private static final Slot[] slots=new Slot[RING];
    private static final ByteBuffer temp=ByteBuffer.allocateDirect(N).order(ByteOrder.nativeOrder());
    // Bound outstanding output to 256 pairs (28.2 MiB). A stalled HDD
    // cannot pause the player or allocate an unlimited recording queue.
    private static final ArrayBlockingQueue<byte[][]> queue=new ArrayBlockingQueue<>(256);
    private static Thread writer;
    private static volatile Throwable failure;
    private static int drops;

    private static DeflaterOutputStream stream(Path path) throws IOException {
        var out=new DeflaterOutputStream(new BufferedOutputStream(Files.newOutputStream(path,StandardOpenOption.CREATE_NEW),1<<21),
                                         new Deflater(1),65536);
        var b=ByteBuffer.allocate(16).order(ByteOrder.LITTLE_ENDIAN);
        out.write(b.put(new byte[]{72,90,83,80,1,0,0,0}).putInt(W).putInt(H).array());
        return out;
    }

    static void prepare(Path dir){
        if(program!=0)return;
        int sh=glCreateShader(GL_COMPUTE_SHADER);
        glShaderSource(sh,SOURCE);glCompileShader(sh);
        if(glGetShaderi(sh,GL_COMPILE_STATUS)==GL_FALSE)throw new IllegalStateException(glGetShaderInfoLog(sh));
        program=glCreateProgram();glAttachShader(program,sh);glLinkProgram(program);glDeleteShader(sh);
        if(glGetProgrami(program,GL_LINK_STATUS)==GL_FALSE)throw new IllegalStateException(glGetProgramInfoLog(program));
        int old=glGetInteger(GL_SHADER_STORAGE_BUFFER_BINDING);
        try{
            for(int i=0;i<RING;i++){
                Slot s=slots[i]=new Slot();
                s.main=buffer();s.other=buffer();
            }
        }finally{glBindBuffer(GL_SHADER_STORAGE_BUFFER,old);}
        writer=Thread.ofPlatform().name("Sparse depth output").start(()->{
            try(var main=stream(dir.resolve("depth.hzsp"));var other=stream(dir.resolve("secondary.hzsp"))){
                while(true){
                    var next=queue.take();
                    if(next.length==0)break;
                    main.write(next[0]);
                    if(next[1]!=null)other.write(next[1]);
                }
            }catch(Throwable err){failure=err;}
        });
    }

    private static int buffer(){
        int buffer=glGenBuffers();
        glBindBuffer(GL_SHADER_STORAGE_BUFFER,buffer);
        glBufferData(GL_SHADER_STORAGE_BUFFER,N,GL_STREAM_READ);
        return buffer;
    }

    static void begin(long now,boolean capture){
        if(program==0 || serial>=5120)return;
        if(first==0)first=now;
        long interval=now-first>10_000_000_000L ? 50_000_000L : 10_000_000L;
        if(!capture && serial>0 && now-last<interval)return;
        last=now;
        var slot=slots[serial%RING];
        flush(slot);
        slot.num=serial++;slot.micros=(now-first)/1000;
        current=slot;
    }
    static boolean active(){return current!=null;}
    static void secondary(int texture,float[] matrix,boolean transpose){
        if(current==null)return;
        if(transpose){
            float[] flat=new float[16];
            for(int i=0;i<16;i++)flat[(i%4)*4+i/4]=matrix[i];
            matrix=flat;
        }
        current.secondary=matrix;
        sample(texture,current.other);
    }

    static void main(Minecraft mc){
        if(current==null)return;
        var target=mc.gameRenderer.mainRenderTarget();
        if(!target.hasDepth()||target.width!=2560||target.height!=1440)return;
        var cam=mc.gameRenderer.mainCamera();
        var p=cam.position();
        current.x=p.x;current.y=p.y;current.z=p.z;
        current.primary=cam.getViewRotationProjectionMatrix(new org.joml.Matrix4f()).get(new float[16]);
        sample(((com.mojang.renderpearl.backend.opengl.GlTexture)target.getDepthTexture()).glId(),current.main);
    }
    static void end(){current=null;}

    private static void sample(int texture,int out){
        int active=glGetInteger(GL_ACTIVE_TEXTURE);
        glActiveTexture(GL_TEXTURE0);
        int previous=glGetInteger(GL_TEXTURE_BINDING_2D);
        int sampler=glGetIntegeri(GL_SAMPLER_BINDING,0);
        int prog=glGetInteger(GL_CURRENT_PROGRAM);
        int storage=glGetInteger(GL_SHADER_STORAGE_BUFFER_BINDING);
        int indexed=glGetIntegeri(GL_SHADER_STORAGE_BUFFER_BINDING,0);
        long start=glGetInteger64i(GL_SHADER_STORAGE_BUFFER_START,0);
        long size=glGetInteger64i(GL_SHADER_STORAGE_BUFFER_SIZE,0);
        try {
            glUseProgram(program);
            glBindTexture(GL_TEXTURE_2D,texture);
            glBindSampler(0,0);
            glBindBufferBase(GL_SHADER_STORAGE_BUFFER,0,out);
            glDispatchCompute((W+7)/8,(H+7)/8,1);
            glMemoryBarrier(GL_BUFFER_UPDATE_BARRIER_BIT|GL_SHADER_STORAGE_BARRIER_BIT);
        }finally{
            if(indexed==0 || size<=0)glBindBufferBase(GL_SHADER_STORAGE_BUFFER,0,indexed);
            else glBindBufferRange(GL_SHADER_STORAGE_BUFFER,0,indexed,start,size);
            glBindBuffer(GL_SHADER_STORAGE_BUFFER,storage);
            glBindTexture(GL_TEXTURE_2D,previous);
            glBindSampler(0,sampler);
            glActiveTexture(active);
            glUseProgram(prog);
        }
    }

    private static byte[] read(Slot s,float[] mat,int buffer){
        if(mat==null)return null;
        var dst=ByteBuffer.allocate(HEADER+N).order(ByteOrder.LITTLE_ENDIAN);
        dst.putInt(s.num).putInt(2560).putInt(1440).putLong(s.micros).putDouble(s.x).putDouble(s.y).putDouble(s.z);
        for(float v:mat)dst.putFloat(v);
        glBindBuffer(GL_SHADER_STORAGE_BUFFER,buffer);temp.clear();
        glGetBufferSubData(GL_SHADER_STORAGE_BUFFER,0,temp);
        dst.put(temp);
        return dst.array();
    }
    private static void flush(Slot s){
        if(s.primary!=null){
            int old=glGetInteger(GL_SHADER_STORAGE_BUFFER_BINDING);
            try{
                if(!queue.offer(new byte[][]{read(s,s.primary,s.main),read(s,s.secondary,s.other)}))drops++;
            } finally {glBindBuffer(GL_SHADER_STORAGE_BUFFER,old);}
        }
        s.primary=null;s.secondary=null;
    }

    static void close(){
        if(program==0)return;
        for(int i=0;i<RING;i++){
            Slot slot=slots[(serial+i)%RING];flush(slot);
            glDeleteBuffers(slot.main);glDeleteBuffers(slot.other);
        }
        glDeleteProgram(program);program=0;
        try{
            while(writer.isAlive()&&!queue.offer(new byte[0][],1,java.util.concurrent.TimeUnit.SECONDS)){}
            writer.join(30_000);
            if(writer.isAlive()||failure!=null)throw new IllegalStateException("Probe output failed",failure);
        }catch(InterruptedException ex){Thread.currentThread().interrupt();throw new IllegalStateException(ex);}
        System.out.println("Sparse depth captures "+serial+" output drops "+drops);
    }
}
